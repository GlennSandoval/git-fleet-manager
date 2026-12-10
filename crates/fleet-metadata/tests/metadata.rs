use std::{
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use fleet_core::{scan_roots, DiscoveryOptions, MultiRootFleet, RepositoryId, RootConfig};
use fleet_metadata::{MetadataStore, RepositoryMetadata, RepositoryState};

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "fleet-metadata-{}-{}-{}",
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

fn root(id: &str, path: &Path, max_depth: usize) -> RootConfig {
    RootConfig {
        id: id.to_owned(),
        path: path.to_owned(),
        options: DiscoveryOptions { max_depth, exclude_dirs: Vec::new() },
    }
}

fn id(root_id: &str, path: impl Into<PathBuf>) -> RepositoryId {
    RepositoryId { root_id: root_id.to_owned(), relative_path: path.into() }
}

fn scan(roots: &[RootConfig]) -> MultiRootFleet {
    scan_roots(roots, NonZeroUsize::MIN).unwrap()
}

fn metadata() -> RepositoryMetadata {
    RepositoryMetadata {
        display_name: Some("Project 🦊".to_owned()),
        pinned: true,
        archived: true,
        notes: "First line\nSecond line\0last".to_owned(),
    }
}

fn assert_metadata(actual: &RepositoryMetadata, expected: &RepositoryMetadata) {
    assert_eq!(actual.display_name, expected.display_name);
    assert_eq!(actual.pinned, expected.pinned);
    assert_eq!(actual.archived, expected.archived);
    assert_eq!(actual.notes, expected.notes);
}

#[test]
fn metadata_persists_across_reopen_and_survives_scans() {
    let temp = TempRoot::new();
    let path = temp.0.join("root");
    let db = temp.0.join("metadata.db");
    fs::create_dir_all(&path).unwrap();
    let config = root("main", &path, 2);
    let repo = id("main", "group/repo");
    let saved = metadata();

    {
        let store = MetadataStore::open(&db).unwrap();
        assert!(store.get(&repo).unwrap().is_none());
        store.set_metadata(&repo, &saved).unwrap();
        let record = store.get(&repo).unwrap().unwrap();
        assert_eq!(record.id, repo);
        assert_eq!(record.state, RepositoryState::Unknown);
        assert_metadata(&record.metadata, &saved);
    }
    init(&path.join("group/repo"));
    {
        let store = MetadataStore::open(&db).unwrap();
        let before = store.get(&repo).unwrap().unwrap();
        assert_eq!(before.state, RepositoryState::Unknown);
        assert_metadata(&before.metadata, &saved);
        store.reconcile(&scan(&[config.clone()])).unwrap();
        let record = store.get(&repo).unwrap().unwrap();
        assert_eq!(record.state, RepositoryState::Active);
        assert_metadata(&record.metadata, &saved);

        let changed = RepositoryMetadata {
            display_name: None,
            pinned: false,
            archived: false,
            notes: "edited".to_owned(),
        };
        store.set_metadata(&repo, &changed).unwrap();
        store.reconcile(&scan(&[config])).unwrap();
        let record = store.get(&repo).unwrap().unwrap();
        assert_eq!(record.state, RepositoryState::Active);
        assert_metadata(&record.metadata, &changed);
    }
    let store = MetadataStore::open(&db).unwrap();
    let records = store.list().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, repo);
    assert_eq!(records[0].state, RepositoryState::Active);
    assert_eq!(records[0].metadata.notes, "edited");
    assert_eq!(records[0].metadata.display_name, None);
    assert!(!records[0].metadata.pinned);
    assert!(!records[0].metadata.archived);
}

#[test]
fn deletion_is_missing_only_for_complete_comparable_scope_across_reopen() {
    let temp = TempRoot::new();
    let path = temp.0.join("root");
    let db = temp.0.join("metadata.db");
    init(&path.join("repo"));
    let config = root("main", &path, 2);
    let repo = id("main", "repo");
    {
        let store = MetadataStore::open(&db).unwrap();
        store.reconcile(&scan(&[config.clone()])).unwrap();
        assert_eq!(store.get(&repo).unwrap().unwrap().state, RepositoryState::Active);
        store.set_metadata(&repo, &metadata()).unwrap();
    }
    fs::remove_dir_all(path.join("repo")).unwrap();
    let store = MetadataStore::open(&db).unwrap();
    store.reconcile(&scan(&[config.clone()])).unwrap();
    let missing = store.get(&repo).unwrap().unwrap();
    assert_eq!(missing.state, RepositoryState::Missing);
    assert_metadata(&missing.metadata, &metadata());

    init(&path.join("repo"));
    store.reconcile(&scan(&[config])).unwrap();
    let restored = store.get(&repo).unwrap().unwrap();
    assert_eq!(restored.state, RepositoryState::Active);
    assert_metadata(&restored.metadata, &metadata());
}

#[test]
fn root_repository_uses_empty_relative_path() {
    let temp = TempRoot::new();
    let path = temp.0.join("root");
    init(&path);
    let config = root("main", &path, 0);
    let repo = id("main", PathBuf::new());
    let store = MetadataStore::open(temp.0.join("metadata.db")).unwrap();
    store.reconcile(&scan(&[config.clone()])).unwrap();
    assert_eq!(store.get(&repo).unwrap().unwrap().state, RepositoryState::Active);
    fs::remove_dir_all(path.join(".git")).unwrap();
    store.reconcile(&scan(&[config])).unwrap();
    assert_eq!(store.get(&repo).unwrap().unwrap().state, RepositoryState::Missing);
}

#[test]
fn changed_policy_omitted_roots_and_relocated_roots_are_unknown() {
    let temp = TempRoot::new();
    let old = temp.0.join("old");
    let new = temp.0.join("new");
    let other = temp.0.join("other");
    init(&old.join("repo"));
    fs::create_dir_all(&new).unwrap();
    fs::create_dir_all(&other).unwrap();
    let db = temp.0.join("metadata.db");
    let repo = id("main", "repo");
    let original = root("main", &old, 2);
    let store = MetadataStore::open(&db).unwrap();
    store.reconcile(&scan(&[original.clone()])).unwrap();
    fs::remove_dir_all(old.join("repo")).unwrap();
    drop(store);
    let store = MetadataStore::open(&db).unwrap();

    let mut changed = original.clone();
    changed.options.exclude_dirs.push("unrelated".into());
    store.reconcile(&scan(&[changed])).unwrap();
    assert_eq!(store.get(&repo).unwrap().unwrap().state, RepositoryState::Unknown);

    init(&old.join("repo"));
    store.reconcile(&scan(&[original.clone()])).unwrap();
    fs::remove_dir_all(old.join("repo")).unwrap();
    store.reconcile(&scan(&[root("other", &other, 2)])).unwrap();
    assert_eq!(store.get(&repo).unwrap().unwrap().state, RepositoryState::Unknown);

    init(&old.join("repo"));
    store.reconcile(&scan(&[original])).unwrap();
    fs::remove_dir_all(old.join("repo")).unwrap();
    store.reconcile(&scan(&[root("main", &new, 2)])).unwrap();
    assert_eq!(store.get(&repo).unwrap().unwrap().state, RepositoryState::Unknown);
}

#[cfg(unix)]
#[test]
fn discovery_errors_make_the_whole_root_unknown_but_not_other_roots() {
    use std::os::unix::fs::symlink;

    let temp = TempRoot::new();
    let a = temp.0.join("a");
    let b = temp.0.join("b");
    init(&a.join("deleted"));
    init(&a.join("present"));
    init(&b.join("deleted"));
    let roots = [root("a", &a, 1), root("b", &b, 1)];
    let store = MetadataStore::open(temp.0.join("metadata.db")).unwrap();
    store.reconcile(&scan(&roots)).unwrap();
    fs::remove_dir_all(a.join("deleted")).unwrap();
    fs::remove_dir_all(b.join("deleted")).unwrap();
    symlink(a.join("does-not-exist"), a.join("dangling")).unwrap();
    let fleet = scan(&roots);
    assert_eq!(fleet.errors.len(), 1);
    assert_eq!(fleet.errors[0].root_id, "a");
    store.reconcile(&fleet).unwrap();
    assert_eq!(store.get(&id("a", "deleted")).unwrap().unwrap().state, RepositoryState::Unknown);
    assert_eq!(store.get(&id("a", "present")).unwrap().unwrap().state, RepositoryState::Active);
    assert_eq!(store.get(&id("b", "deleted")).unwrap().unwrap().state, RepositoryState::Missing);
}

#[test]
fn candidate_is_active_even_when_git_inspection_fails() {
    let temp = TempRoot::new();
    let path = temp.0.join("root");
    fs::create_dir_all(path.join("broken/.git")).unwrap();
    let fleet = scan(&[root("main", &path, 1)]);
    assert!(fleet.errors.is_empty());
    assert_eq!(fleet.repositories.len(), 1);
    assert!(fleet.repositories[0].repository.status.is_err());
    let store = MetadataStore::open(temp.0.join("metadata.db")).unwrap();
    store.reconcile(&fleet).unwrap();
    assert_eq!(store.get(&id("main", "broken")).unwrap().unwrap().state, RepositoryState::Active);
}

#[test]
fn excluded_hidden_too_deep_and_blocked_paths_are_not_missing() {
    let temp = TempRoot::new();
    let path = temp.0.join("root");
    init(&path.join("parent/child"));
    let mut config = root("main", &path, 2);
    config.options.exclude_dirs.push("excluded".into());
    let store = MetadataStore::open(temp.0.join("metadata.db")).unwrap();
    store.reconcile(&scan(&[config.clone()])).unwrap();
    let hidden = id("main", ".hidden/repo");
    let excluded = id("main", "excluded/repo");
    let deep = id("main", "one/two/three");
    for repo in [&hidden, &excluded, &deep] {
        store.set_metadata(repo, &metadata()).unwrap();
    }
    // The newly discovered parent stops traversal before its previous child.
    fs::create_dir_all(path.join("parent/.git")).unwrap();
    let fleet = scan(&[config]);
    assert!(fleet.errors.is_empty());
    store.reconcile(&fleet).unwrap();
    for repo in [&hidden, &excluded, &deep, &id("main", "parent/child")] {
        assert_eq!(store.get(repo).unwrap().unwrap().state, RepositoryState::Unknown, "{repo:?}");
    }
    assert_eq!(store.get(&id("main", "parent")).unwrap().unwrap().state, RepositoryState::Active);
}

#[test]
fn rejects_invalid_identifiers_and_database_errors() {
    let temp = TempRoot::new();
    let store = MetadataStore::open(temp.0.join("metadata.db")).unwrap();
    let invalid = [
        id("", "repo"),
        id("main", "../repo"),
        id("main", "a/../repo"),
        id("main", temp.0.join("absolute")),
    ];
    for repo in invalid {
        assert!(store.get(&repo).is_err(), "accepted {repo:?}");
        assert!(store.set_metadata(&repo, &metadata()).is_err(), "accepted {repo:?}");
    }
    assert!(store.list().unwrap().is_empty());
    assert!(MetadataStore::open(&temp.0).is_err());
    let corrupt = temp.0.join("corrupt.db");
    fs::write(&corrupt, b"not a sqlite database").unwrap();
    assert!(MetadataStore::open(corrupt).is_err());
}

#[test]
fn invalid_reconciliation_is_atomic() {
    let temp = TempRoot::new();
    let path = temp.0.join("root");
    init(&path.join("a"));
    init(&path.join("z"));
    let mut fleet = scan(&[root("main", &path, 1)]);
    assert_eq!(fleet.repositories.len(), 2);
    let store = MetadataStore::open(temp.0.join("metadata.db")).unwrap();
    let existing = id("main", "existing");
    store.set_metadata(&existing, &metadata()).unwrap();
    fleet.repositories[1].id.relative_path = PathBuf::from("../invalid");
    assert!(store.reconcile(&fleet).is_err());
    assert!(store.get(&id("main", "a")).unwrap().is_none());
    let record = store.get(&existing).unwrap().unwrap();
    assert_eq!(record.state, RepositoryState::Unknown);
    assert_metadata(&record.metadata, &metadata());
    assert_eq!(store.list().unwrap().len(), 1);
}

#[cfg(unix)]
#[test]
fn native_non_utf8_identifiers_round_trip_without_collisions() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    let temp = TempRoot::new();
    let db = temp.0.join("metadata.db");
    let first = id("main", PathBuf::from(OsString::from_vec(b"repo-\xff".to_vec())));
    let second = id("main", PathBuf::from(OsString::from_vec(b"repo-\xfe".to_vec())));
    {
        let store = MetadataStore::open(&db).unwrap();
        store.set_metadata(&first, &metadata()).unwrap();
        let mut different = metadata();
        different.notes = "different".to_owned();
        store.set_metadata(&second, &different).unwrap();
    }
    let store = MetadataStore::open(&db).unwrap();
    assert_eq!(store.get(&first).unwrap().unwrap().id, first);
    assert_eq!(store.get(&first).unwrap().unwrap().metadata.notes, metadata().notes);
    assert_eq!(store.get(&second).unwrap().unwrap().id, second);
    assert_eq!(store.get(&second).unwrap().unwrap().metadata.notes, "different");
    assert_eq!(store.list().unwrap().len(), 2);
}

#[cfg(unix)]
#[test]
fn non_utf8_policy_changes_remain_distinct_after_reopen() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    let temp = TempRoot::new();
    let path = temp.0.join("root");
    let db = temp.0.join("metadata.db");
    init(&path.join("repo"));
    let mut config = root("main", &path, 1);
    config.options.exclude_dirs.push(OsString::from_vec(b"skip-\xff".to_vec()));
    {
        let store = MetadataStore::open(&db).unwrap();
        store.reconcile(&scan(&[config.clone()])).unwrap();
    }
    fs::remove_dir_all(path.join("repo")).unwrap();
    config.options.exclude_dirs = vec![OsString::from_vec(b"skip-\xfe".to_vec())];
    let store = MetadataStore::open(&db).unwrap();
    store.reconcile(&scan(&[config])).unwrap();
    assert_eq!(store.get(&id("main", "repo")).unwrap().unwrap().state, RepositoryState::Unknown);
}
