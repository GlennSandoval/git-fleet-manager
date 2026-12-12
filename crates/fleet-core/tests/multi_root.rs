use std::{
    collections::HashSet,
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use fleet_core::{scan_roots, DiscoveryOptions, RepositoryId, RootConfig};

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "fleet-multi-root-{}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn init(path: &Path) {
    fs::create_dir_all(path).unwrap();
    let output = Command::new("git").args(["init", "-q"]).arg(path).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn root(id: &str, path: PathBuf, max_depth: usize) -> RootConfig {
    RootConfig {
        id: id.to_owned(),
        path,
        options: DiscoveryOptions { max_depth, exclude_dirs: Vec::new() },
    }
}

fn workers(count: usize) -> NonZeroUsize {
    NonZeroUsize::new(count).unwrap()
}

fn id(root_id: &str, relative_path: impl Into<PathBuf>) -> RepositoryId {
    RepositoryId { root_id: root_id.to_owned(), relative_path: relative_path.into() }
}

#[test]
fn orders_multiple_roots_and_preserves_identities_across_rescans() {
    let temp = TempRoot::new();
    let a = temp.0.join("first");
    let z = temp.0.join("second");
    init(&a.join("zeta"));
    init(&a.join("alpha"));
    init(&a.join("skip/hidden-repo"));
    init(&z.join("alpha"));
    init(&z.join("nested/deep"));
    let mut first = root("a", a.clone(), 2);
    first.options.exclude_dirs.push("skip".into());
    let roots = vec![root("z", z.clone(), 1), first];
    let expected = vec![id("a", "alpha"), id("a", "zeta"), id("z", "alpha")];

    for count in [1, 2, 8] {
        let before = SystemTime::now();
        let fleet = scan_roots(&roots, workers(count)).unwrap();
        let after = SystemTime::now();
        assert!(before <= fleet.started_at && fleet.started_at <= fleet.finished_at && fleet.finished_at <= after);
        assert!(fleet.errors.is_empty(), "{:?}", fleet.errors);
        assert_eq!(fleet.roots.iter().map(|root| root.id.as_str()).collect::<Vec<_>>(), ["a", "z"]);
        assert_eq!(fleet.repositories.iter().map(|item| &item.id).collect::<Vec<_>>(), expected.iter().collect::<Vec<_>>());
        assert_eq!(fleet.repositories.iter().map(|item| &item.repository.path).collect::<Vec<_>>(),
            [&fs::canonicalize(a.join("alpha")).unwrap(), &fs::canonicalize(a.join("zeta")).unwrap(), &fs::canonicalize(z.join("alpha")).unwrap()]);
        assert!(fleet.repositories.iter().all(|item| item.repository.status.is_ok()));
        let unique: HashSet<_> = fleet.repositories.iter().map(|item| &item.id).collect();
        assert_eq!(unique.len(), expected.len());
    }
    assert!(scan_roots(&[], workers(1)).is_err());
}

#[test]
fn identity_survives_root_relocation_but_changes_when_repository_is_renamed() {
    let temp = TempRoot::new();
    let old_root = temp.0.join("old-root");
    let new_root = temp.0.join("new-root");
    init(&old_root.join("group/repo"));
    let scan = |path: PathBuf| scan_roots(&[root("stable", path, 2)], workers(2)).unwrap();
    let before = scan(old_root.clone());
    assert_eq!(before.repositories[0].id, id("stable", "group/repo"));
    fs::rename(&old_root, &new_root).unwrap();
    let relocated = scan(new_root.clone());
    assert_eq!(relocated.repositories.len(), 1);
    assert_eq!(relocated.repositories[0].id, before.repositories[0].id);
    assert_eq!(relocated.repositories[0].repository.path, fs::canonicalize(new_root.join("group/repo")).unwrap());
    fs::rename(new_root.join("group/repo"), new_root.join("group/renamed")).unwrap();
    let renamed = scan(new_root);
    assert_eq!(renamed.repositories.len(), 1);
    assert_eq!(renamed.repositories[0].id, id("stable", "group/renamed"));
    assert_ne!(renamed.repositories[0].id, before.repositories[0].id);
}

#[test]
fn rejects_invalid_ids_paths_and_overlapping_roots() {
    let temp = TempRoot::new();
    let parent = temp.0.join("parent");
    let child = parent.join("child");
    let other = temp.0.join("other");
    fs::create_dir_all(&child).unwrap();
    fs::create_dir_all(&other).unwrap();
    let file = temp.0.join("file");
    fs::write(&file, b"not a directory").unwrap();
    let cases = vec![
        vec![root("", parent.clone(), 1)],
        vec![root("same", parent.clone(), 1), root("same", other.clone(), 1)],
        vec![root("missing", temp.0.join("missing"), 1)],
        vec![root("file", file, 1)],
        vec![root("one", parent.clone(), 1), root("two", parent.clone(), 1)],
        vec![root("one", parent.clone(), 1), root("two", child.clone(), 1)],
        vec![root("two", child, 1), root("one", parent.clone(), 1)],
        vec![root("one", parent.clone(), 1), root("two", parent.join("../parent"), 1)],
    ];
    for roots in cases {
        assert!(scan_roots(&roots, workers(2)).is_err(), "accepted invalid roots: {roots:?}");
    }
    // Validation must reject the entire request, not return results for valid roots.
    assert!(scan_roots(&[root("valid", other, 1), root("invalid", temp.0.join("missing"), 1)], workers(1)).is_err());
}

#[test]
fn root_repository_has_empty_relative_path() {
    let temp = TempRoot::new();
    let repo = temp.0.join("repo");
    init(&repo);
    let mut config = root("root-repo", repo.clone(), 0);
    config.options.exclude_dirs.push("repo".into());
    let fleet = scan_roots(&[config], workers(1)).unwrap();
    assert!(fleet.errors.is_empty());
    assert_eq!(fleet.repositories.len(), 1);
    assert_eq!(fleet.repositories[0].id, id("root-repo", PathBuf::new()));
    assert_eq!(fleet.repositories[0].repository.path, fs::canonicalize(repo).unwrap());
}

#[cfg(unix)]
#[test]
fn retains_discovery_errors_failed_summaries_and_non_utf8_identity() {
    use std::{ffi::OsString, os::unix::{ffi::OsStringExt, fs::symlink}};

    let temp = TempRoot::new();
    let path = temp.0.join("root");
    fs::create_dir_all(&path).unwrap();
    #[cfg(not(target_os = "macos"))]
    let name = OsString::from_vec(b"repo-\xff".to_vec());
    #[cfg(target_os = "macos")]
    let name = OsString::from_vec(b"repo".to_vec());
    init(&path.join(&name));
    fs::create_dir_all(path.join("broken/.git")).unwrap();
    symlink(path.join("missing"), path.join("dangling")).unwrap();
    let before = SystemTime::now();
    let fleet = scan_roots(&[root("root", path.clone(), 1)], workers(2)).unwrap();
    let after = SystemTime::now();
    assert!(before <= fleet.started_at && fleet.started_at <= fleet.finished_at && fleet.finished_at <= after);
    assert_eq!(fleet.errors.len(), 1);
    assert_eq!(fleet.errors[0].root_id, "root");
    assert_eq!(fleet.errors[0].error.path, fs::canonicalize(&path).unwrap().join("dangling"));
    let good = fleet.repositories.iter().find(|item| item.id == id("root", PathBuf::from(&name))).unwrap();
    assert!(good.repository.status.is_ok());
    let broken = fleet.repositories.iter().find(|item| item.id == id("root", "broken")).unwrap();
    assert!(broken.repository.status.is_err());
}

#[cfg(unix)]
#[test]
fn rejects_aliases_to_same_or_nested_canonical_roots() {
    use std::os::unix::fs::symlink;

    let temp = TempRoot::new();
    let parent = temp.0.join("parent");
    let child = parent.join("child");
    fs::create_dir_all(&child).unwrap();
    let alias = temp.0.join("alias");
    symlink(&parent, &alias).unwrap();
    assert!(scan_roots(&[root("a", parent.clone(), 1), root("b", alias.clone(), 1)], workers(1)).is_err());
    assert!(scan_roots(&[root("a", parent, 1), root("b", alias.join("child"), 1)], workers(1)).is_err());
}
