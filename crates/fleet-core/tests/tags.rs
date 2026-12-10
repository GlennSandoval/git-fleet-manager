use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn lists_lightweight_and_annotated_tags() {
    let root = std::env::temp_dir().join(format!("fleet-tags-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    assert!(fleet_core::tags(&root).unwrap().is_empty());
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["commit", "--allow-empty", "-qm", "initial"]);
    let commit = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["tag", "light"]);
    git(&root, &["tag", "-a", "annotated", "-m", "release"]);
    let tag_object = git(&root, &["rev-parse", "refs/tags/annotated"]);
    assert_eq!(fleet_core::tags(&root).unwrap(), vec![
        fleet_core::Tag { name: "annotated".into(), object_id: tag_object, target_id: Some(commit.clone()) },
        fleet_core::Tag { name: "light".into(), object_id: commit, target_id: None },
    ]);
    assert!(fleet_core::tags(root.join("missing")).is_err());
    fs::remove_dir_all(root).unwrap();
}
