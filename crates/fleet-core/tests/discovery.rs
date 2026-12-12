use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn discovers_repositories_and_respects_depth() {
    let root = std::env::temp_dir().join(format!("fleet-core-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(root.join("group/repo")).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).arg(root.join("group/repo")).status().unwrap().success());
    assert!(Command::new("git").arg("-C").arg(root.join("group/repo")).args(["symbolic-ref", "HEAD", "refs/heads/fleet-test"]).status().unwrap().success());
    assert!(fleet_core::discover(&root, 1).unwrap().repositories.is_empty());
    let found = fleet_core::discover(&root, 2).unwrap();
    assert!(found.errors.is_empty());
    assert_eq!(found.repositories, vec![fs::canonicalize(root.join("group/repo")).unwrap()]);
    assert!(fleet_core::discover(root.join("missing"), 2).is_err());
    let options = fleet_core::DiscoveryOptions {
        max_depth: 2,
        exclude_dirs: vec!["group".into()],
    };
    assert!(fleet_core::discover_with_options(&root, &options).unwrap().repositories.is_empty());
    assert!(fleet_core::scan_with_options(&root, &options).unwrap().repositories.is_empty());
    let options = fleet_core::DiscoveryOptions {
        max_depth: 0,
        exclude_dirs: vec!["repo".into()],
    };
    assert_eq!(
        fleet_core::discover_with_options(root.join("group/repo"), &options).unwrap().repositories,
        vec![fs::canonicalize(root.join("group/repo")).unwrap()]
    );
    fs::create_dir_all(root.join("broken/.git")).unwrap();
    fs::create_dir_all(root.join("second")).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).arg(root.join("second")).status().unwrap().success());
    let options = fleet_core::DiscoveryOptions { max_depth: 2, exclude_dirs: Vec::new() };
    let before = SystemTime::now();
    let sequential = fleet_core::scan_with_options(&root, &options).unwrap();
    assert!(sequential.observed_at >= before && sequential.observed_at <= SystemTime::now());
    for workers in [1, 2, 8] {
        let before = SystemTime::now();
        let parallel = fleet_core::scan_with_workers(&root, &options, std::num::NonZeroUsize::new(workers).unwrap()).unwrap();
        assert!(parallel.observed_at >= before && parallel.observed_at <= SystemTime::now());
        assert_eq!(parallel.repositories.iter().map(|repo| &repo.path).collect::<Vec<_>>(), sequential.repositories.iter().map(|repo| &repo.path).collect::<Vec<_>>());
        assert_eq!(parallel.errors.iter().map(|error| &error.path).collect::<Vec<_>>(), sequential.errors.iter().map(|error| &error.path).collect::<Vec<_>>());
    }
    for workers in [1, 2] {
        let repo = root.join("group/repo");
        let missing = root.join("missing");
        let before = SystemTime::now();
        let fleet = fleet_core::inspect_repositories(vec![repo.clone(), missing.clone(), repo.clone()], std::num::NonZeroUsize::new(workers).unwrap());
        assert!(fleet.observed_at >= before && fleet.observed_at <= SystemTime::now());
        assert_eq!(fleet.repositories.iter().map(|item| &item.path).collect::<Vec<_>>(), vec![&repo, &missing, &repo]);
        assert!(fleet.repositories[1].status.is_err());
        assert!(fleet.errors.is_empty());
        let before = SystemTime::now();
        let empty = fleet_core::inspect_repositories(Vec::new(), std::num::NonZeroUsize::new(workers).unwrap());
        assert!(empty.observed_at >= before && empty.observed_at <= SystemTime::now());
        assert!(empty.repositories.is_empty() && empty.errors.is_empty());
    }
    fs::remove_dir_all(root.join("second")).unwrap();
    let before = SystemTime::now();
    let fleet = fleet_core::scan(&root, 2).unwrap();
    assert!(fleet.observed_at >= before && fleet.observed_at <= SystemTime::now());
    assert_eq!(fleet.repositories.len(), 2);
    assert_eq!(fleet.repositories[1].path, fs::canonicalize(root.join("group/repo")).unwrap());
    assert_eq!(fleet.repositories[1].head.as_ref().unwrap(), &fleet_core::Head::Branch("fleet-test".into()));
    assert!(fleet.repositories[0].status.is_err());
    assert!(fleet.errors.is_empty());
    fs::remove_dir_all(root).unwrap();
}
