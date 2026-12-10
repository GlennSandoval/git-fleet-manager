use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn lists_the_index_from_a_subdirectory() {
    let root = std::env::temp_dir().join(format!("fleet-tracked-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(root.join("sub")).unwrap();
    git(&root, &["init", "-q"]);
    fs::write(root.join("outside\nname"), "tracked").unwrap();
    fs::write(root.join("sub/tracked"), "tracked").unwrap();
    git(&root, &["add", "."]);
    fs::remove_file(root.join("outside\nname")).unwrap();
    fs::write(root.join("sub/untracked"), "untracked").unwrap();
    let paths = fleet_core::tracked_paths(root.join("sub")).unwrap();
    assert_eq!(paths, [Path::new("outside\nname"), Path::new("sub/tracked")]);
    git(&root, &["rm", "--cached", "sub/tracked"]);
    assert_eq!(fleet_core::tracked_paths(&root).unwrap(), [Path::new("outside\nname")]);
    assert!(fleet_core::tracked_paths(root.join("missing")).is_err());
    fs::remove_dir_all(root).unwrap();
}
