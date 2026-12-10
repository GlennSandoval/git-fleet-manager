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
    let trees = fleet_core::worktrees(&repo).unwrap();
    assert_eq!(trees.len(), 2);
    assert_eq!(trees[0].path, fs::canonicalize(&repo).unwrap());
    assert_eq!(trees[1].path, fs::canonicalize(&worktree).unwrap());
    assert_eq!(trees[1].branch.as_deref(), Some("refs/heads/other"));
    assert!(!trees[1].detached);
    git(&worktree, &["checkout", "--detach", "-q"]);
    let trees = fleet_core::worktrees(&repo).unwrap();
    assert!(trees[1].detached);
    assert_eq!(trees[1].branch, None);
    assert_eq!(fleet_core::repository_root(&worktree).unwrap(), fs::canonicalize(&worktree).unwrap());
    git(&base, &["init", "--bare", "-q", "bare"]);
    let bare = fleet_core::worktrees(base.join("bare")).unwrap();
    assert_eq!(bare.len(), 1);
    assert!(bare[0].bare);
    assert_eq!(bare[0].head, None);
    assert!(fleet_core::repository_root(base.join("bare")).is_err());
    assert!(fleet_core::repository_root(base.join("missing")).is_err());
    fs::remove_dir_all(base).unwrap();
}
