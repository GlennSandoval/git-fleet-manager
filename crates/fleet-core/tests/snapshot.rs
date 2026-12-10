use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

use fleet_core::{Snapshot, SnapshotError, TreeEntryKind};

static NEXT_REPO: AtomicUsize = AtomicUsize::new(0);

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "fleet-snapshot-{}-{}",
            std::process::id(),
            NEXT_REPO.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        let repo = Self(path);
        repo.git(&["init", "-q"]);
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@example.com"]);
        repo.git(&["config", "gc.auto", "0"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git").arg("-C").arg(&self.0).args(args).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "test"]);
        self.git(&["rev-parse", "HEAD"])
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn snapshot_remains_pinned_after_head_moves() {
    let repo = Repo::new();
    fs::create_dir(repo.0.join("dir")).unwrap();
    fs::write(repo.0.join("dir/old"), b"old contents").unwrap();
    let old_commit = repo.commit();
    let snapshot = Snapshot::resolve(&repo.0, "HEAD").unwrap();
    assert_eq!(snapshot.commit_id(), old_commit);

    fs::remove_file(repo.0.join("dir/old")).unwrap();
    fs::write(repo.0.join("dir/new"), b"new contents").unwrap();
    assert_ne!(repo.commit(), old_commit);

    let root = snapshot.list_tree("").unwrap();
    let dir = root.iter().find(|entry| entry.path == Path::new("dir")).unwrap();
    assert!(matches!(dir.kind, TreeEntryKind::Tree));
    assert!(!dir.object_id.is_empty());
    let entries = snapshot.list_tree("dir").unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, Path::new("dir/old"));
    assert!(matches!(entries[0].kind, TreeEntryKind::Blob));
    assert_eq!(snapshot.read_file("dir/old", 100).unwrap(), b"old contents");
    assert!(matches!(snapshot.read_file("dir/new", 100), Err(SnapshotError::NotFound)));
}

#[test]
fn binary_files_enforce_size_limits_and_type_errors() {
    let repo = Repo::new();
    fs::create_dir(repo.0.join("dir")).unwrap();
    let bytes = b"\0\xff\nabc";
    fs::write(repo.0.join("dir/binary"), bytes).unwrap();
    fs::write(repo.0.join("empty"), b"").unwrap();
    repo.commit();
    let snapshot = Snapshot::resolve(&repo.0, "HEAD").unwrap();

    assert_eq!(snapshot.read_file("dir/binary", bytes.len()).unwrap(), bytes);
    assert!(matches!(snapshot.read_file("dir/binary", bytes.len() - 1), Err(SnapshotError::TooLarge)));
    assert_eq!(snapshot.read_file("empty", 0).unwrap(), b"");
    assert!(matches!(snapshot.read_file("missing", 100), Err(SnapshotError::NotFound)));
    assert!(matches!(snapshot.list_tree("missing"), Err(SnapshotError::NotFound)));
    assert!(matches!(snapshot.read_file("dir", 100), Err(SnapshotError::UnsupportedType)));
    assert!(matches!(snapshot.list_tree("dir/binary"), Err(SnapshotError::UnsupportedType)));
}

#[cfg(unix)]
#[test]
fn symlinks_and_submodules_are_listed_but_never_followed() {
    use std::os::unix::fs::symlink;

    let repo = Repo::new();
    fs::create_dir(repo.0.join("target")).unwrap();
    fs::write(repo.0.join("target/file"), b"secret").unwrap();
    symlink("target", repo.0.join("link")).unwrap();
    let commit = repo.commit();
    repo.git(&["update-index", "--add", "--cacheinfo", &format!("160000,{commit},module")]);
    repo.git(&["commit", "-qm", "add submodule"]);
    let snapshot = Snapshot::resolve(&repo.0, "HEAD").unwrap();
    let entries = snapshot.list_tree("").unwrap();
    let link = entries.iter().find(|entry| entry.path == Path::new("link")).unwrap();
    let module = entries.iter().find(|entry| entry.path == Path::new("module")).unwrap();
    assert!(matches!(link.kind, TreeEntryKind::Symlink));
    assert!(matches!(module.kind, TreeEntryKind::Submodule));
    assert_eq!(module.object_id, commit);
    for path in ["link", "module"] {
        assert!(matches!(snapshot.read_file(path, 100), Err(SnapshotError::UnsupportedType)));
        assert!(matches!(snapshot.list_tree(path), Err(SnapshotError::UnsupportedType)));
    }
    assert!(snapshot.read_file("link/file", 100).is_err());
    assert!(snapshot.read_file("module/file", 100).is_err());
}

#[test]
fn rejects_invalid_revisions_and_paths_and_reports_git_failures() {
    let repo = Repo::new();
    fs::write(repo.0.join("file"), b"data").unwrap();
    repo.commit();
    for revision in ["", "--all", "--help"] {
        assert!(matches!(Snapshot::resolve(&repo.0, revision), Err(SnapshotError::InvalidRevision)));
    }
    assert!(matches!(Snapshot::resolve(&repo.0, "refs/heads/does-not-exist"), Err(SnapshotError::InvalidRevision)));
    let snapshot = Snapshot::resolve(&repo.0, "HEAD").unwrap();
    for path in ["/absolute", "../file", "dir/../file", "./file"] {
        assert!(matches!(snapshot.read_file(path, 100), Err(SnapshotError::InvalidPath)), "{path}");
        assert!(matches!(snapshot.list_tree(path), Err(SnapshotError::InvalidPath)), "{path}");
    }
    assert!(matches!(snapshot.read_file("", 100), Err(SnapshotError::InvalidPath)));
    let not_repo = repo.0.join("not-a-repository");
    fs::create_dir(&not_repo).unwrap();
    // A missing working directory makes the Git invocation fail independently of revision lookup.
    assert!(matches!(Snapshot::resolve(not_repo.join("missing"), "HEAD"), Err(SnapshotError::Git(_))));
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn preserves_non_utf8_paths() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let repo = Repo::new();
    let name = OsStr::from_bytes(b"file-\xff");
    fs::write(repo.0.join(name), b"content").unwrap();
    repo.commit();
    let snapshot = Snapshot::resolve(&repo.0, "HEAD").unwrap();
    let entries = snapshot.list_tree("").unwrap();
    assert!(entries.iter().any(|entry| entry.path == Path::new(name)));
    assert_eq!(snapshot.read_file(name, 7).unwrap(), b"content");
}
