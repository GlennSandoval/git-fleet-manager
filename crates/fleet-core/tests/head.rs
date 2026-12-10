use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};
use fleet_core::{head, Head};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn reads_unborn_branch_and_detached_head() {
    let root = std::env::temp_dir().join(format!("fleet-head-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["checkout", "-qb", "fleet-test"]);
    assert_eq!(head(&root).unwrap(), Head::Branch("fleet-test".into()));
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["commit", "--allow-empty", "-qm", "initial"]);
    assert_eq!(head(&root).unwrap(), Head::Branch("fleet-test".into()));
    let oid = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["checkout", "--detach", "-q"]);
    assert_eq!(head(&root).unwrap(), Head::Detached(oid));
    assert!(head(root.join("missing")).is_err());
    fs::remove_dir_all(root).unwrap();
}
