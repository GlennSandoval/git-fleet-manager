use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

use fleet_actions::staging::{apply, preview, stage_file, unstage_file, Error, Selection};
use fleet_core::DiffKind;

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

struct Repo(PathBuf);
impl Repo {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("fleet-staging-{}-{}", std::process::id(), NEXT_ROOT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();
        git(&path, &["init", "-q"]);
        git(&path, &["config", "user.name", "Fleet Test"]);
        git(&path, &["config", "user.email", "fleet-test@example.com"]);
        git(&path, &["config", "commit.gpgsign", "false"]);
        Self(path)
    }
    fn commit(&self, name: &str, contents: &[u8]) {
        fs::write(self.0.join(name), contents).unwrap();
        git(&self.0, &["add", "--", name]);
        git(&self.0, &["commit", "-qm", "base"]);
    }
}
impl Drop for Repo {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}
fn git(path: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("git").arg("-C").arg(path).args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
        .env("GIT_TERMINAL_PROMPT", "0").output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    output.stdout
}
fn index(repo: &Repo, path: &str) -> Vec<u8> {
    git(&repo.0, &["show", &format!(":{path}")])
}

#[test]
fn files_require_confirmation_and_support_unborn_head() {
    let repo = Repo::new();
    fs::write(repo.0.join("new"), b"one\ntwo\n").unwrap();
    assert!(matches!(stage_file(&repo.0, "new", false), Err(Error::ConfirmationRequired)));
    assert_eq!(git(&repo.0, &["ls-files", "-z"]), b"");
    stage_file(&repo.0, "new", true).unwrap();
    assert_eq!(index(&repo, "new"), b"one\ntwo\n");
    assert!(matches!(unstage_file(&repo.0, "new", false), Err(Error::ConfirmationRequired)));
    assert_eq!(index(&repo, "new"), b"one\ntwo\n");
    unstage_file(&repo.0, "new", true).unwrap();
    assert_eq!(git(&repo.0, &["ls-files", "-z"]), b"");
    assert_eq!(fs::read(repo.0.join("new")).unwrap(), b"one\ntwo\n");
}

#[test]
fn stage_a_hunk_and_unstage_it_without_touching_the_worktree() {
    let repo = Repo::new();
    repo.commit("file", b"a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n");
    let changed = b"A\nb\nc\nd\ne\nf\ng\nh\ni\nJ\n";
    fs::write(repo.0.join("file"), changed).unwrap();
    let view = preview(&repo.0, "file", DiffKind::Unstaged).unwrap();
    assert_eq!(view.patch(), fleet_core::diff_path(&repo.0, DiffKind::Unstaged, "file").unwrap());
    assert_eq!(view.hunks().len(), 2);
    apply(&view, &[Selection::Hunk(0)], true).unwrap();
    assert_eq!(index(&repo, "file"), b"A\nb\nc\nd\ne\nf\ng\nh\ni\nj\n");
    let staged = preview(&repo.0, "file", DiffKind::Staged).unwrap();
    apply(&staged, &[Selection::Hunk(0)], true).unwrap();
    assert_eq!(index(&repo, "file"), b"a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n");
    assert_eq!(fs::read(repo.0.join("file")).unwrap(), changed);
}

#[test]
fn select_individual_lines_in_both_directions() {
    let repo = Repo::new();
    repo.commit("file", b"one\ntwo\nthree\n");
    fs::write(repo.0.join("file"), b"one\nTWO\nTHREE\n").unwrap();
    let view = preview(&repo.0, "file", DiffKind::Unstaged).unwrap();
    let changes = &view.hunks()[0].lines;
    let removed = changes.iter().position(|l| !l.addition && l.content == b"two").unwrap();
    let added = changes.iter().position(|l| l.addition && l.content == b"TWO").unwrap();
    apply(&view, &[Selection::Line { hunk: 0, line: removed }, Selection::Line { hunk: 0, line: added }], true).unwrap();
    assert_eq!(index(&repo, "file"), b"one\nTWO\nthree\n");
    let view = preview(&repo.0, "file", DiffKind::Staged).unwrap();
    apply(&view, &[Selection::Hunk(0)], true).unwrap();
    assert_eq!(index(&repo, "file"), b"one\ntwo\nthree\n");
}

#[test]
fn partial_unstage_of_new_file_on_unborn_branch() {
    let repo = Repo::new();
    fs::write(repo.0.join("new"), b"first\nsecond\nthird\n").unwrap();
    stage_file(&repo.0, "new", true).unwrap();
    let view = preview(&repo.0, "new", DiffKind::Staged).unwrap();
    let line = view.hunks()[0].lines.iter().position(|line| line.content == b"second").unwrap();
    apply(&view, &[Selection::Line { hunk: 0, line }], true).unwrap();
    assert_eq!(index(&repo, "new"), b"first\nthird\n");
    assert_eq!(fs::read(repo.0.join("new")).unwrap(), b"first\nsecond\nthird\n");
}

#[test]
fn stale_and_invalid_selections_leave_index_unchanged() {
    let repo = Repo::new();
    repo.commit("file", b"before\n");
    fs::write(repo.0.join("file"), b"after\n").unwrap();
    let view = preview(&repo.0, "file", DiffKind::Unstaged).unwrap();
    assert!(matches!(apply(&view, &[Selection::Hunk(0)], false), Err(Error::ConfirmationRequired)));
    assert!(matches!(apply(&view, &[], true), Err(Error::Invalid(_))));
    assert!(matches!(apply(&view, &[Selection::Hunk(0), Selection::Hunk(0)], true), Err(Error::Invalid(_))));
    assert!(matches!(apply(&view, &[Selection::Line { hunk: 0, line: 100 }], true), Err(Error::Invalid(_))));
    fs::write(repo.0.join("file"), b"changed again\n").unwrap();
    assert!(matches!(apply(&view, &[Selection::Hunk(0)], true), Err(Error::Stale)));
    assert_eq!(index(&repo, "file"), b"before\n");
}

#[test]
fn paths_are_literal_and_cannot_select_a_directory() {
    let repo = Repo::new();
    fs::write(repo.0.join("[a]"), b"literal\n").unwrap();
    fs::write(repo.0.join("a"), b"other\n").unwrap();
    stage_file(&repo.0, "[a]", true).unwrap();
    assert_eq!(git(&repo.0, &["ls-files", "-z"]), b"[a]\0");
    assert!(matches!(stage_file(&repo.0, "../outside", true), Err(Error::Invalid(_))));
    fs::create_dir(repo.0.join("dir")).unwrap();
    fs::write(repo.0.join("dir/child"), b"child\n").unwrap();
    assert!(matches!(stage_file(&repo.0, "dir", true), Err(Error::Invalid(_))));
    assert_eq!(git(&repo.0, &["ls-files", "-z"]), b"[a]\0");
}

#[test]
fn preserve_missing_final_newline_and_report_unsupported_binary_diff() {
    let repo = Repo::new();
    repo.commit("file", b"old");
    fs::write(repo.0.join("file"), b"new").unwrap();
    let view = preview(&repo.0, "file", DiffKind::Unstaged).unwrap();
    assert!(view.hunks()[0].lines.iter().all(|line| !line.has_newline));
    apply(&view, &[Selection::Hunk(0)], true).unwrap();
    assert_eq!(index(&repo, "file"), b"new");
    fs::write(repo.0.join("file"), b"binary\0data").unwrap();
    assert!(matches!(preview(&repo.0, "file", DiffKind::Unstaged), Err(Error::Invalid(_))));
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn native_non_utf8_filename_round_trips() {
    use std::os::unix::ffi::OsStringExt;
    let repo = Repo::new();
    let name = std::ffi::OsString::from_vec(b"nonutf-\xff".to_vec());
    fs::write(repo.0.join(&name), b"one\n").unwrap();
    stage_file(&repo.0, &name, true).unwrap();
    let view = preview(&repo.0, &name, DiffKind::Staged).unwrap();
    apply(&view, &[Selection::Hunk(0)], true).unwrap();
    assert_eq!(git(&repo.0, &["ls-files", "-z"]), b"");
    assert_eq!(fs::read(repo.0.join(name)).unwrap(), b"one\n");
}
