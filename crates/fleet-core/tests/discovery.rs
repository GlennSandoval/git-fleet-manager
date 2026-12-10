use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn discovers_repositories_and_respects_depth() {
    let root = std::env::temp_dir().join(format!("fleet-core-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(root.join("group/repo")).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).arg(root.join("group/repo")).status().unwrap().success());
    assert!(fleet_core::discover(&root, 1).unwrap().repositories.is_empty());
    let found = fleet_core::discover(&root, 2).unwrap();
    assert!(found.errors.is_empty());
    assert_eq!(found.repositories, vec![fs::canonicalize(root.join("group/repo")).unwrap()]);
    assert!(fleet_core::discover(root.join("missing"), 2).is_err());
    fs::create_dir_all(root.join("broken/.git")).unwrap();
    let fleet = fleet_core::scan(&root, 2).unwrap();
    assert_eq!(fleet.repositories.len(), 1);
    assert_eq!(fleet.repositories[0].path, fs::canonicalize(root.join("group/repo")).unwrap());
    assert_eq!(fleet.errors.len(), 1);
    assert_eq!(fleet.errors[0].path, fs::canonicalize(root.join("broken")).unwrap());
    fs::remove_dir_all(root).unwrap();
}
