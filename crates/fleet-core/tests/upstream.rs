use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn reports_divergence_and_missing_upstream() {
    let root = std::env::temp_dir().join(format!("fleet-upstream-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["symbolic-ref", "HEAD", "refs/heads/base"]);
    assert_eq!(fleet_core::upstream(&root).unwrap(), None);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["commit", "--allow-empty", "-qm", "initial"]);
    git(&root, &["checkout", "-qb", "topic"]);
    assert_eq!(fleet_core::upstream(&root).unwrap(), None);
    git(&root, &["branch", "--set-upstream-to=base"]);
    git(&root, &["commit", "--allow-empty", "-qm", "topic"]);
    git(&root, &["checkout", "-q", "base"]);
    git(&root, &["commit", "--allow-empty", "-qm", "base"]);
    git(&root, &["checkout", "-q", "topic"]);
    assert_eq!(fleet_core::upstream(&root).unwrap(), Some(fleet_core::Upstream { reference: "refs/heads/base".into(), ahead: 1, behind: 1 }));
    git(&root, &["checkout", "--detach", "-q"]);
    assert_eq!(fleet_core::upstream(&root).unwrap(), None);
    git(&root, &["checkout", "-q", "topic"]);
    git(&root, &["update-ref", "-d", "refs/heads/base"]);
    assert!(fleet_core::upstream(&root).is_err());
    assert!(fleet_core::upstream(root.join("missing")).is_err());
    fs::remove_dir_all(root).unwrap();
}
