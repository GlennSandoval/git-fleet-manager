#[cfg(unix)]
mod unix {
    use std::{
        fs,
        os::unix::fs::symlink,
        path::{Path, PathBuf},
        sync::atomic::{AtomicUsize, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    use fleet_core::{browse_directory, BrowseEntryKind, DiscoveryOptions};

    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "fleet-browse-{}-{}-{}",
                std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn dir(&self, path: &str) {
            fs::create_dir_all(self.0.join(path)).unwrap();
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn options(max_depth: usize) -> DiscoveryOptions {
        DiscoveryOptions { max_depth, exclude_dirs: vec!["skip".into()] }
    }

    #[test]
    fn lists_direct_children_in_path_order_and_stops_at_depth_limit() {
        let root = TempRoot::new();
        root.dir("z/child/grandchild");
        root.dir("a");
        fs::write(root.0.join("ordinary-file"), b"not a directory").unwrap();
        let opts = options(2);

        let entries = browse_directory(&root.0, "", &opts).unwrap();
        assert_eq!(entries.iter().map(|e| e.path.as_path()).collect::<Vec<_>>(), vec![Path::new("a"), Path::new("z")]);
        assert!(entries.iter().all(|e| matches!(e.kind, BrowseEntryKind::Directory) && e.error.is_none()));
        let entries = browse_directory(&root.0, "z", &opts).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, Path::new("z/child"));
        assert!(matches!(entries[0].kind, BrowseEntryKind::Directory));
        assert!(browse_directory(&root.0, "z/child", &opts).unwrap().is_empty());
        assert!(browse_directory(&root.0, "z/child/grandchild", &opts).is_err());
        assert!(browse_directory(&root.0, "", &options(0)).unwrap().is_empty());
        assert!(browse_directory(&root.0, "z", &options(0)).is_err());
    }

    #[test]
    fn lists_hidden_and_configured_names_as_excluded_without_entering_them() {
        let root = TempRoot::new();
        for path in [".hidden/child", "skip/child", "skipped/child", "parent/skip/child"] {
            root.dir(path);
        }
        let opts = options(4);
        let entries = browse_directory(&root.0, "", &opts).unwrap();
        assert_eq!(entries.iter().map(|e| e.path.as_path()).collect::<Vec<_>>(), vec![Path::new(".hidden"), Path::new("parent"), Path::new("skip"), Path::new("skipped")]);
        for index in [0, 2] {
            assert!(matches!(entries[index].kind, BrowseEntryKind::Excluded));
            assert!(entries[index].error.is_none());
        }
        assert!(matches!(entries[3].kind, BrowseEntryKind::Directory));
        let nested = browse_directory(&root.0, "parent", &opts).unwrap();
        assert_eq!(nested[0].path, Path::new("parent/skip"));
        assert!(matches!(nested[0].kind, BrowseEntryKind::Excluded));
        for path in [".hidden", ".hidden/child", "skip", "skip/child", "parent/skip/child"] {
            assert!(browse_directory(&root.0, path, &opts).is_err(), "{path}");
        }
        assert!(browse_directory(&root.0, "skipped", &opts).is_ok());
    }

    #[test]
    fn recognizes_git_files_and_directories_and_never_descends_into_candidates() {
        let root = TempRoot::new();
        root.dir("dir-repo/.git");
        root.dir("dir-repo/nested/.git");
        root.dir("file-repo/child");
        fs::write(root.0.join("file-repo/.git"), b"gitdir: elsewhere\n").unwrap();
        let opts = options(4);
        let entries = browse_directory(&root.0, "", &opts).unwrap();
        assert_eq!(entries.iter().map(|e| e.path.as_path()).collect::<Vec<_>>(), vec![Path::new("dir-repo"), Path::new("file-repo")]);
        assert!(entries.iter().all(|e| matches!(e.kind, BrowseEntryKind::Repository) && e.error.is_none()));
        for path in ["dir-repo", "dir-repo/nested", "file-repo", "file-repo/child"] {
            assert!(browse_directory(&root.0, path, &opts).is_err(), "{path}");
        }
    }

    #[test]
    fn excludes_live_symlinks_and_reports_dangling_symlinks() {
        let root = TempRoot::new();
        root.dir("target/child");
        root.dir("broken-marker");
        symlink("target", root.0.join("link")).unwrap();
        symlink("missing", root.0.join("dangling")).unwrap();
        symlink("missing", root.0.join("broken-marker/.git")).unwrap();
        let opts = options(3);
        let entries = browse_directory(&root.0, "", &opts).unwrap();
        let entry = |name: &str| entries.iter().find(|e| e.path == Path::new(name)).unwrap();
        assert!(matches!(entry("link").kind, BrowseEntryKind::Excluded));
        assert!(entry("link").error.is_none());
        for name in ["dangling", "broken-marker"] {
            assert!(matches!(entry(name).kind, BrowseEntryKind::Inaccessible), "{name}");
            assert!(entry(name).error.is_some(), "{name}");
        }
        for path in ["link", "link/child", "dangling", "broken-marker"] {
            assert!(browse_directory(&root.0, path, &opts).is_err(), "{path}");
        }
    }

    #[test]
    fn rejects_absolute_parent_missing_and_non_directory_paths() {
        let root = TempRoot::new();
        root.dir("inside");
        fs::write(root.0.join("file"), b"data").unwrap();
        let opts = options(4);
        for path in [Path::new(".."), Path::new("inside/../inside"), Path::new("missing"), Path::new("file"), root.0.as_path()] {
            assert!(browse_directory(&root.0, path, &opts).is_err(), "{}", path.display());
        }
    }

    #[test]
    fn root_name_and_root_symlink_do_not_trigger_child_exclusion() {
        let root = TempRoot::new();
        root.dir(".hidden/child");
        root.dir("skip/child");
        symlink("skip", root.0.join("root-link")).unwrap();
        let opts = options(1);
        for path in [root.0.join(".hidden"), root.0.join("skip"), root.0.join("root-link")] {
            let entries = browse_directory(path, "", &opts).unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].path, Path::new("child"));
            assert!(matches!(entries[0].kind, BrowseEntryKind::Directory));
        }
    }
}

#[cfg(not(unix))]
#[test]
fn browsing_requires_filesystem_boundary_support() {
    let options = fleet_core::DiscoveryOptions { max_depth: 1, exclude_dirs: Vec::new() };
    let error = fleet_core::browse_directory(std::env::temp_dir(), "", &options).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
}
