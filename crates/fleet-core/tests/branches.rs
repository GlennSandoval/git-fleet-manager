use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn lists_local_branches_and_current_worktree() {
    let root = std::env::temp_dir().join(format!("fleet-branches-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    assert!(fleet_core::branches(&root).unwrap().is_empty());
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["commit", "--allow-empty", "-qm", "initial"]);
    let tip = git(&root, &["rev-parse", "HEAD"]);
    let last_commit_time = git(&root, &["show", "-s", "--format=%ct", "HEAD"]).parse().unwrap();
    git(&root, &["branch", "feature/test"]);
    let branches = fleet_core::branches(&root).unwrap();
    assert_eq!(branches, vec![
        fleet_core::Branch { name: "feature/test".into(), tip: tip.clone(), is_current: false, last_commit_time },
        fleet_core::Branch { name: "main".into(), tip, is_current: true, last_commit_time },
    ]);
    git(&root, &["checkout", "--detach", "-q"]);
    assert!(fleet_core::branches(&root).unwrap().iter().all(|branch| !branch.is_current));
    assert!(fleet_core::branches(root.join("missing")).is_err());
    fs::remove_dir_all(root).unwrap();
}
