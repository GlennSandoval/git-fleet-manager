use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn finds_roots_of_worktrees_and_rejects_bare_repositories() {
    let base = std::env::temp_dir().join(format!("fleet-root-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    let repo = base.join("repo with spaces");
    fs::create_dir_all(repo.join("nested")).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["commit", "--allow-empty", "-qm", "initial"]);
    assert_eq!(fleet_core::repository_root(repo.join("nested")).unwrap(), fs::canonicalize(&repo).unwrap());
    let worktree = base.join("linked");
    git(&repo, &["worktree", "add", "-qb", "other", worktree.to_str().unwrap()]);
    assert_eq!(fleet_core::repository_root(&worktree).unwrap(), fs::canonicalize(&worktree).unwrap());
    git(&base, &["init", "--bare", "-q", "bare"]);
    assert!(fleet_core::repository_root(base.join("bare")).is_err());
    assert!(fleet_core::repository_root(base.join("missing")).is_err());
    fs::remove_dir_all(base).unwrap();
}
