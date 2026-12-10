use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn reports_staged_unstaged_untracked_and_renamed_paths() {
    let root = std::env::temp_dir().join(format!("fleet-status-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    fs::write(root.join("old"), "initial").unwrap();
    fs::write(root.join("both"), "initial").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "initial"]);
    assert!(fleet_core::status(&root).unwrap().is_clean());
    git(&root, &["mv", "old", "new name"]);
    fs::write(root.join("both"), "staged").unwrap();
    git(&root, &["add", "both"]);
    fs::write(root.join("both"), "unstaged").unwrap();
    fs::write(root.join("untracked"), "new").unwrap();
    let status = fleet_core::status(&root).unwrap();
    assert!(!status.is_clean());
    assert_eq!(status.staged, [Path::new("both"), Path::new("new name")]);
    assert_eq!(status.unstaged, [Path::new("both")]);
    assert_eq!(status.untracked, [Path::new("untracked")]);
    assert!(fleet_core::status(root.join("missing")).is_err());
    fs::remove_dir_all(root).unwrap();
}
