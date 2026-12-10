use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn lists_stashes_newest_first() {
    let root = std::env::temp_dir().join(format!("fleet-stash-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    fs::write(root.join("file"), "initial").unwrap();
    git(&root, &["add", "file"]);
    git(&root, &["commit", "-qm", "initial"]);
    assert!(fleet_core::stashes(&root).unwrap().is_empty());
    fs::write(root.join("file"), "first").unwrap();
    git(&root, &["stash", "push", "-qm", "first"]);
    let first = git(&root, &["rev-parse", "stash@{0}"]);
    fs::write(root.join("file"), "second").unwrap();
    git(&root, &["stash", "push", "-qm", "second"]);
    let second = git(&root, &["rev-parse", "stash@{0}"]);
    let stashes = fleet_core::stashes(&root).unwrap();
    assert_eq!(stashes.len(), 2);
    assert_eq!((&stashes[0].id, stashes[0].selector.as_str()), (&second, "stash@{0}"));
    assert!(stashes[0].message.ends_with(": second"));
    assert_eq!((&stashes[1].id, stashes[1].selector.as_str()), (&first, "stash@{1}"));
    assert!(fleet_core::stashes(root.join("missing")).is_err());
    fs::remove_dir_all(root).unwrap();
}
