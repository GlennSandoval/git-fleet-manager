use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

use fleet_actions::{execute, Action, ActionError, ActionOutput, ActionPolicy};

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "fleet-actions-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn init(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap();
        git(&path, &["init", "-q"]);
        git(&path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        configure(&path);
        path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn configure(path: &Path) {
    git(path, &["config", "user.name", "Fleet Test"]);
    git(path, &["config", "user.email", "fleet-test@example.com"]);
    git(path, &["config", "commit.gpgsign", "false"]);
    git(path, &["config", "gc.auto", "0"]);
}

fn commit_file(path: &Path, name: &str, contents: &str) {
    fs::write(path.join(name), contents).unwrap();
    git(path, &["add", "--", name]);
    git(path, &["commit", "-qm", "test commit"]);
}

fn policy(protected: &[&str]) -> ActionPolicy {
    ActionPolicy { protected_branches: protected.iter().map(|s| (*s).to_owned()).collect() }
}

fn result(path: &Path, action: &Action, policy: &ActionPolicy, confirmed: bool) -> Result<ActionOutput, ActionError> {
    let mut results = execute(&[path.to_path_buf()], action, policy, confirmed);
    assert_eq!(results.len(), 1);
    let result = results.pop().unwrap();
    assert_eq!(result.path, path);
    result.outcome
}

fn branch_exists(path: &Path, branch: &str) -> bool {
    Command::new("git")
        .arg("-C").arg(path)
        .args(["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")])
        .status().unwrap().success()
}

fn remote_pair(root: &TempRoot) -> (PathBuf, PathBuf) {
    let source = root.init("source");
    commit_file(&source, "tracked", "base\n");
    let remote = root.0.join("remote.git");
    git(&root.0, &["init", "--bare", "-q", remote.to_str().unwrap()]);
    git(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(&source, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&source, &["push", "-qu", "origin", "main"]);
    let clone = root.0.join("clone");
    git(&root.0, &["clone", "-q", remote.to_str().unwrap(), clone.to_str().unwrap()]);
    configure(&clone);
    (source, clone)
}

#[test]
fn clean_preview_is_read_only_and_excludes_ignored_files() {
    let root = TempRoot::new();
    let repo = root.init("repo");
    commit_file(&repo, ".gitignore", "ignored/\n");
    fs::create_dir_all(repo.join("untracked-dir")).unwrap();
    fs::create_dir_all(repo.join("ignored")).unwrap();
    fs::write(repo.join("untracked-dir/file"), "keep").unwrap();
    fs::write(repo.join("line\nbreak"), "keep too").unwrap();
    fs::write(repo.join("ignored/file"), "ignored").unwrap();
    let nested = repo.join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    fs::write(nested.join("inside"), "nested").unwrap();

    let output = result(&repo, &Action::CleanPreview, &policy(&[]), false).unwrap();
    let ActionOutput::CleanPreview(paths) = output else { panic!("expected clean preview") };
    assert!(paths.contains(&PathBuf::from("untracked-dir/file")), "{paths:?}");
    assert!(paths.contains(&PathBuf::from("line\nbreak")), "{paths:?}");
    assert!(!paths.iter().any(|p| p.starts_with("ignored")), "{paths:?}");
    assert!(!paths.iter().any(|p| p == Path::new("nested/inside")), "{paths:?}");
    assert_eq!(fs::read(repo.join("untracked-dir/file")).unwrap(), b"keep");
    assert_eq!(fs::read(repo.join("line\nbreak")).unwrap(), b"keep too");
    assert_eq!(fs::read(repo.join("ignored/file")).unwrap(), b"ignored");
    assert_eq!(fs::read(nested.join("inside")).unwrap(), b"nested");
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn clean_preview_preserves_non_utf8_names() {
    use std::os::unix::ffi::OsStringExt;

    let root = TempRoot::new();
    let repo = root.init("repo");
    commit_file(&repo, "tracked", "base");
    let name = PathBuf::from(std::ffi::OsString::from_vec(b"odd-\xff-name".to_vec()));
    fs::write(repo.join(&name), "data").unwrap();
    let output = result(&repo, &Action::CleanPreview, &policy(&[]), false).unwrap();
    let ActionOutput::CleanPreview(paths) = output else { panic!("expected clean preview") };
    assert!(paths.contains(&name), "{paths:?}");
    assert_eq!(fs::read(repo.join(name)).unwrap(), b"data");
}

#[test]
fn mutations_require_confirmation_without_changing_repository() {
    let root = TempRoot::new();
    let (source, clone) = remote_pair(&root);
    git(&clone, &["branch", "removable"]);
    commit_file(&source, "tracked", "remote change\n");
    git(&source, &["push", "-q"]);
    let before = git(&clone, &["rev-parse", "HEAD"]);

    assert!(matches!(result(&clone, &Action::Pull, &policy(&[]), false), Err(ActionError::ConfirmationRequired)));
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), before);
    assert!(matches!(result(&clone, &Action::DeleteBranch("removable".into()), &policy(&[]), false), Err(ActionError::ConfirmationRequired)));
    assert!(branch_exists(&clone, "removable"));
}

#[test]
fn protected_and_checked_out_branches_are_not_deleted() {
    let root = TempRoot::new();
    let repo = root.init("repo");
    commit_file(&repo, "tracked", "base");
    git(&repo, &["branch", "protected"]);
    let protected = policy(&["protected", "main"]);
    assert!(matches!(result(&repo, &Action::DeleteBranch("protected".into()), &protected, true), Err(ActionError::ProtectedBranch)));
    assert!(matches!(result(&repo, &Action::DeleteBranch("main".into()), &protected, true), Err(ActionError::ProtectedBranch)));
    assert!(branch_exists(&repo, "protected"));
    assert!(branch_exists(&repo, "main"));

    assert!(matches!(result(&repo, &Action::DeleteBranch("main".into()), &policy(&[]), true), Err(ActionError::Preflight(_)) | Err(ActionError::Git(_))));
    assert!(branch_exists(&repo, "main"));
    git(&repo, &["branch", "other-worktree"]);
    let worktree = root.0.join("worktree");
    git(&repo, &["worktree", "add", "-q", worktree.to_str().unwrap(), "other-worktree"]);
    assert!(matches!(result(&repo, &Action::DeleteBranch("other-worktree".into()), &policy(&[]), true), Err(ActionError::Preflight(_)) | Err(ActionError::Git(_))));
    assert!(branch_exists(&repo, "other-worktree"));
    assert_eq!(git(&worktree, &["branch", "--show-current"]), "other-worktree");
}

#[test]
fn only_merged_local_branches_can_be_deleted() {
    let root = TempRoot::new();
    let repo = root.init("repo");
    commit_file(&repo, "tracked", "base");
    git(&repo, &["branch", "merged"]);
    git(&repo, &["checkout", "-qb", "unmerged"]);
    commit_file(&repo, "feature", "new work");
    git(&repo, &["checkout", "-q", "main"]);

    assert!(matches!(result(&repo, &Action::DeleteBranch("merged".into()), &policy(&[]), true), Ok(ActionOutput::BranchDeleted)));
    assert!(!branch_exists(&repo, "merged"));
    assert!(matches!(result(&repo, &Action::DeleteBranch("unmerged".into()), &policy(&[]), true), Err(ActionError::Git(_)) | Err(ActionError::Preflight(_))));
    assert!(branch_exists(&repo, "unmerged"));
    assert!(matches!(result(&repo, &Action::DeleteBranch("--all".into()), &policy(&[]), true), Err(ActionError::Preflight(_))));
    assert!(branch_exists(&repo, "main"));
}

#[test]
fn pull_fast_forwards_and_dirty_worktrees_are_rejected() {
    let root = TempRoot::new();
    let (source, clone) = remote_pair(&root);
    commit_file(&source, "tracked", "remote one\n");
    git(&source, &["push", "-q"]);
    assert!(matches!(result(&clone, &Action::Pull, &policy(&[]), true), Ok(ActionOutput::Pulled)));
    assert_eq!(fs::read_to_string(clone.join("tracked")).unwrap(), "remote one\n");
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), git(&source, &["rev-parse", "HEAD"]));

    commit_file(&source, "tracked", "remote two\n");
    git(&source, &["push", "-q"]);
    let before = git(&clone, &["rev-parse", "HEAD"]);
    fs::write(clone.join("tracked"), "local changes\n").unwrap();
    assert!(matches!(result(&clone, &Action::Pull, &policy(&[]), true), Err(ActionError::Preflight(_))));
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), before);
    assert_eq!(fs::read_to_string(clone.join("tracked")).unwrap(), "local changes\n");

    git(&clone, &["checkout", "--", "tracked"]);
    fs::write(clone.join("untracked"), "untracked work").unwrap();
    assert!(matches!(result(&clone, &Action::Pull, &policy(&[]), true), Err(ActionError::Preflight(_))));
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), before);
    assert_eq!(fs::read_to_string(clone.join("untracked")).unwrap(), "untracked work");

    fs::remove_file(clone.join("untracked")).unwrap();
    fs::write(clone.join("tracked"), "staged work\n").unwrap();
    git(&clone, &["add", "--", "tracked"]);
    assert!(matches!(result(&clone, &Action::Pull, &policy(&[]), true), Err(ActionError::Preflight(_))));
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&clone, &["diff", "--cached", "--name-only"]), "tracked");
}

#[test]
fn pull_requires_upstream_and_attached_head() {
    let root = TempRoot::new();
    let repo = root.init("repo");
    commit_file(&repo, "tracked", "base");
    assert!(matches!(result(&repo, &Action::Pull, &policy(&[]), true), Err(ActionError::Preflight(_))));
    git(&repo, &["checkout", "--detach", "-q"]);
    assert!(matches!(result(&repo, &Action::Pull, &policy(&[]), true), Err(ActionError::Preflight(_))));
}

#[test]
fn pull_reports_git_failure_when_fast_forward_is_impossible() {
    let root = TempRoot::new();
    let (source, clone) = remote_pair(&root);
    commit_file(&source, "remote", "remote work");
    git(&source, &["push", "-q"]);
    commit_file(&clone, "local", "local work");
    let before = git(&clone, &["rev-parse", "HEAD"]);
    assert!(matches!(result(&clone, &Action::Pull, &policy(&[]), true), Err(ActionError::Git(_))));
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), before);
    assert_eq!(fs::read_to_string(clone.join("local")).unwrap(), "local work");
    assert!(!clone.join("remote").exists());
}

#[test]
fn fleet_results_are_isolated_and_keep_input_order() {
    let root = TempRoot::new();
    let first = root.init("first");
    let second = root.init("second");
    let third = root.init("third");
    commit_file(&first, "tracked", "one");
    commit_file(&second, "tracked", "two");
    commit_file(&third, "tracked", "three");
    git(&first, &["branch", "candidate"]);
    git(&third, &["branch", "candidate"]);
    let missing = root.0.join("not-a-repository");
    fs::create_dir(&missing).unwrap();
    let paths = vec![first.clone(), missing.clone(), second.clone(), third.clone()];
    let results = execute(&paths, &Action::DeleteBranch("candidate".into()), &policy(&[]), true);
    assert_eq!(results.len(), paths.len());
    assert_eq!(results.iter().map(|r| &r.path).collect::<Vec<_>>(), paths.iter().collect::<Vec<_>>());
    assert!(matches!(&results[0].outcome, Ok(ActionOutput::BranchDeleted)));
    assert!(matches!(&results[1].outcome, Err(ActionError::Preflight(_)) | Err(ActionError::Git(_))));
    assert!(matches!(&results[2].outcome, Err(ActionError::Preflight(_)) | Err(ActionError::Git(_))));
    assert!(matches!(&results[3].outcome, Ok(ActionOutput::BranchDeleted)));
    assert!(!branch_exists(&first, "candidate"));
    assert!(!branch_exists(&third, "candidate"));
    assert!(branch_exists(&second, "main"));
}
