use std::{fs, path::{Path, PathBuf}, process::Command, sync::atomic::{AtomicUsize, Ordering}};

use fleet_actions::{workflows::{execute, Workflow}, ActionError};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Repo(PathBuf);
impl Repo {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("fleet-workflows-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&path).unwrap();
        git(&path, &["init", "-q"]);
        git(&path, &["config", "user.name", "Test"]);
        git(&path, &["config", "user.email", "test@example.com"]);
        fs::write(path.join("file"), "initial\n").unwrap();
        git(&path, &["add", "file"]);
        git(&path, &["commit", "-qm", "initial"]);
        Self(path)
    }
}
impl Drop for Repo { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(path).args(args)
        .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_INDEX_FILE")
        .output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn confirmation_precedes_all_git_calls() {
    let path = Path::new("/nonexistent/fleet-actions-workflow-test");
    let operations = [
        Workflow::Commit { message: "test".into() },
        Workflow::Checkout { branch: "main".into() },
        Workflow::StashPush { message: None, include_untracked: true },
        Workflow::StashApply { object_id: "bad".into() },
        Workflow::Push { remote: "origin".into(), branch: "main".into() },
    ];
    for op in operations { assert!(matches!(execute(path, &op, false), Err(ActionError::ConfirmationRequired))); }
}

#[test]
fn commit_only_uses_index_and_checkout_does_not_discard_changes() {
    let repo = Repo::new();
    git(&repo.0, &["branch", "other"]);
    fs::write(repo.0.join("file"), "staged\n").unwrap();
    git(&repo.0, &["add", "file"]);
    fs::write(repo.0.join("file"), "unstaged\n").unwrap();
    execute(&repo.0, &Workflow::Commit { message: "- safe message".into() }, true).unwrap();
    assert_eq!(git(&repo.0, &["show", "HEAD:file"]), "staged");
    assert_eq!(fs::read_to_string(repo.0.join("file")).unwrap(), "unstaged\n");
    let error = execute(&repo.0, &Workflow::Checkout { branch: "other".into() }, true);
    assert!(matches!(error, Err(ActionError::Git(_))));
    assert_eq!(fs::read_to_string(repo.0.join("file")).unwrap(), "unstaged\n");
    assert!(matches!(execute(&repo.0, &Workflow::Checkout { branch: "--detach".into() }, true), Err(ActionError::Preflight(_))));
    git(&repo.0, &["restore", "file"]);
    execute(&repo.0, &Workflow::Checkout { branch: "other".into() }, true).unwrap();
    assert_eq!(git(&repo.0, &["branch", "--show-current"]), "other");
}

#[test]
fn stash_apply_uses_immutable_id_and_reports_conflicts() {
    let repo = Repo::new();
    fs::write(repo.0.join("file"), "first\n").unwrap();
    fs::write(repo.0.join("untracked"), "extra\n").unwrap();
    execute(&repo.0, &Workflow::StashPush { message: Some("first".into()), include_untracked: true }, true).unwrap();
    let first = git(&repo.0, &["rev-parse", "refs/stash"]);
    assert!(!repo.0.join("untracked").exists());
    fs::write(repo.0.join("file"), "second\n").unwrap();
    execute(&repo.0, &Workflow::StashPush { message: None, include_untracked: false }, true).unwrap();
    assert!(matches!(execute(&repo.0, &Workflow::StashApply { object_id: "stash@{0}".into() }, true), Err(ActionError::Preflight(_))));
    execute(&repo.0, &Workflow::StashApply { object_id: first.clone() }, true).unwrap();
    assert_eq!(fs::read_to_string(repo.0.join("file")).unwrap(), "first\n");
    assert_eq!(fs::read_to_string(repo.0.join("untracked")).unwrap(), "extra\n");
    assert_eq!(git(&repo.0, &["stash", "list"]).lines().count(), 2);
    git(&repo.0, &["add", "file"]);
    git(&repo.0, &["commit", "-qm", "conflicting change"]);
    let second = git(&repo.0, &["rev-parse", "refs/stash"]);
    assert!(matches!(execute(&repo.0, &Workflow::StashApply { object_id: second }, true), Err(ActionError::Git(_))));
    assert!(fs::read_to_string(repo.0.join("file")).unwrap().contains("<<<<<<<"));
    assert_eq!(git(&repo.0, &["stash", "list"]).lines().count(), 2);
}

#[test]
fn push_is_explicit_and_rejects_non_fast_forward() {
    let repo = Repo::new();
    let remote = repo.0.join("remote.git");
    git(&repo.0, &["init", "--bare", "-q", remote.to_str().unwrap()]);
    git(&repo.0, &["remote", "add", "origin", remote.to_str().unwrap()]);
    let push = Workflow::Push { remote: "origin".into(), branch: "published".into() };
    execute(&repo.0, &push, true).unwrap();
    let original = git(&remote, &["rev-parse", "refs/heads/published"]);
    fs::write(repo.0.join("file"), "new\n").unwrap();
    git(&repo.0, &["add", "file"]);
    git(&repo.0, &["commit", "-qm", "new"]);
    execute(&repo.0, &push, true).unwrap();
    let updated = git(&remote, &["rev-parse", "refs/heads/published"]);
    assert_ne!(updated, original);
    git(&repo.0, &["reset", "--hard", &original]);
    assert!(matches!(execute(&repo.0, &push, true), Err(ActionError::Git(_))));
    assert_eq!(git(&remote, &["rev-parse", "refs/heads/published"]), updated);
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn native_non_utf8_repository_path_is_supported() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let repo = Repo::new();
    let dir = repo.0.join(OsString::from_vec(b"nested-\xff".to_vec()));
    fs::create_dir(&dir).unwrap();
    fs::write(repo.0.join("file"), "changed\n").unwrap();
    git(&repo.0, &["add", "file"]);
    execute(&dir, &Workflow::Commit { message: "native path".into() }, true).unwrap();
    assert_eq!(git(&repo.0, &["log", "-1", "--format=%s"]), "native path");
}
