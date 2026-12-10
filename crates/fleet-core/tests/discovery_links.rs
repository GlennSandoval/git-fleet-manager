#[cfg(unix)]
#[test]
fn reports_broken_links_without_following_valid_directory_links() {
    use std::{fs, os::unix::fs::symlink, time::{SystemTime, UNIX_EPOCH}};
    let root = std::env::temp_dir().join(format!("fleet-links-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(root.join("broken-repo")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    fs::create_dir_all(root.join("target/.git")).unwrap();
    symlink("missing", root.join("broken-repo/.git")).unwrap();
    symlink("missing", root.join("broken-link")).unwrap();
    symlink("target", root.join("link")).unwrap();
    let found = fleet_core::discover(&root, 2).unwrap();
    assert_eq!(found.repositories, vec![fs::canonicalize(root.join("target")).unwrap()]);
    let paths: std::collections::HashSet<_> = found.errors.iter().map(|error| error.path.as_path()).collect();
    assert_eq!(paths.len(), 2);
    assert!(paths.contains(root.join("broken-repo").as_path()));
    assert!(paths.contains(root.join("broken-link").as_path()));
    let fleet = fleet_core::scan(&root, 2).unwrap();
    assert!(fleet.errors.iter().any(|error| error.path == root.join("broken-repo")));
    fs::remove_dir_all(root).unwrap();
}
