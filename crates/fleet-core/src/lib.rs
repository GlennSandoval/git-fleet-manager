//! Core functionality for working with fleets of local Git repositories.

mod git;
mod fleet_roots;
pub use fleet_roots::{scan_roots, IdentifiedRepository, MultiRootFleet, RepositoryId, RootConfig, RootDiscoveryError};
mod activity;
pub use activity::{Activity, ActivityBucket};
mod tags;
pub use tags::{tags, Tag};
mod worktree;
pub use worktree::{worktrees, Worktree};
mod root;
pub use root::repository_root;
mod diff;
pub use diff::{diff, diff_path, DiffKind};
mod remotes;
pub use remotes::{remotes, Remote};
mod stash;
pub use stash::{stashes, Stash};
mod branches;
pub use branches::{branches, Branch};
mod commit;
pub use commit::{head_commit, recent_commits, Commit};
mod upstream;
pub use upstream::{upstream, Upstream};
mod tracked;
pub use tracked::tracked_paths;
mod head;
pub use head::{head, Head};
mod status;
pub use status::{Status, status};

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::ffi::OsString;

/// The outcome of discovering repositories beneath a root directory.
///
/// Errors identify paths that could not be inspected. A result with errors is
/// incomplete and must not be used as proof that a repository is absent.
#[derive(Debug)]
pub struct Discovery {
    pub repositories: Vec<PathBuf>,
    pub errors: Vec<DiscoveryError>,
}

/// A path that could not be inspected during discovery.
#[derive(Debug)]
pub struct DiscoveryError {
    pub path: PathBuf,
    pub error: io::Error,
}

/// Controls recursive repository discovery.
#[derive(Debug, Clone, Default)]
pub struct DiscoveryOptions {
    /// Maximum directory depth below the root; zero checks only the root.
    pub max_depth: usize,
    /// Directory names to skip at any depth, in addition to hidden names.
    pub exclude_dirs: Vec<OsString>,
}

/// Discover working trees beneath `root`, without following directory symlinks.
///
/// The root is depth zero. Once a repository is found, its children are not
/// searched. An invalid root returns an error; failures below it are reported
/// in the result so callers can distinguish incomplete discovery from success.
/// Hidden directories are skipped, as in the proof of concept.
pub fn discover(root: impl AsRef<Path>, max_depth: usize) -> io::Result<Discovery> {
    discover_with_options(root, &DiscoveryOptions {
        max_depth,
        ..DiscoveryOptions::default()
    })
}

/// Discover repositories with additional directory exclusions.
///
/// Exclusions match complete directory names at any depth, not paths or globs.
/// The root itself is always checked, even if its name is excluded.
pub fn discover_with_options(root: impl AsRef<Path>, options: &DiscoveryOptions) -> io::Result<Discovery> {
    let root = fs::canonicalize(root)?;
    if !fs::metadata(&root)?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "root is not a directory"));
    }
    let mut result = Discovery { repositories: Vec::new(), errors: Vec::new() };
    walk(&root, 0, options, &mut result);
    result.repositories.sort();
    Ok(result)
}

/// Independently queried repository fields. An error identifies a failed
/// operation rather than substituting an empty or clean value.
#[derive(Debug)]
pub struct Repository {
    pub path: PathBuf,
    pub head: io::Result<Head>,
    pub status: io::Result<Status>,
    pub latest_commit: io::Result<Option<Commit>>,
    pub activity: io::Result<Activity>,
    pub branches: io::Result<Vec<Branch>>,
    pub remotes: io::Result<Vec<Remote>>,
    pub stash_count: io::Result<usize>,
    pub upstream: io::Result<Option<Upstream>>,
}

/// Fleet results; discovery errors and failed repository fields indicate
/// incomplete results.
#[derive(Debug)]
pub struct Fleet {
    pub repositories: Vec<Repository>,
    pub errors: Vec<DiscoveryError>,
}

/// Discover repositories and query their summaries.
///
/// Discovery failures are reported separately from repository field failures.
/// Separate Git operations do not form an atomic snapshot.
pub fn scan(root: impl AsRef<Path>, max_depth: usize) -> io::Result<Fleet> {
    scan_with_options(root, &DiscoveryOptions { max_depth, ..DiscoveryOptions::default() })
}

/// Scan a fleet using the given discovery options.
pub fn scan_with_options(root: impl AsRef<Path>, options: &DiscoveryOptions) -> io::Result<Fleet> {
    scan_with_workers(root, options, std::num::NonZeroUsize::MIN)
}

/// Scan a fleet with a bounded number of concurrent repository queries.
///
/// Results use the same path order and error semantics as [`scan_with_options`].
/// Each worker runs at most one Git query at a time. Discovery itself is
/// sequential; status and HEAD are separate, non-atomic Git operations.
pub fn scan_with_workers(
    root: impl AsRef<Path>,
    options: &DiscoveryOptions,
    max_workers: std::num::NonZeroUsize,
) -> io::Result<Fleet> {
    let discovery = discover_with_options(root, options)?;
    let mut fleet = inspect_repositories(discovery.repositories, max_workers);
    let mut errors = discovery.errors;
    errors.append(&mut fleet.errors);
    fleet.errors = errors;
    Ok(fleet)
}

/// Query known repository paths without traversing their parent directories.
///
/// Input order is preserved. Paths are reported as supplied and may name a
/// working tree or a directory within it. Each input is queried independently,
/// including duplicates.
pub fn inspect_repositories(
    paths: Vec<PathBuf>,
    max_workers: std::num::NonZeroUsize,
) -> Fleet {
    if max_workers.get() == 1 {
        let mut fleet = Fleet { repositories: Vec::new(), errors: Vec::new() };
        for path in paths {
            fleet.repositories.push(inspect(&path));
        }
        return fleet;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::with_capacity(paths.len()));
    std::thread::scope(|scope| {
        for _ in 0..max_workers.get().min(paths.len()) {
            let paths = &paths;
            let next = &next;
            let results = &results;
            scope.spawn(move || loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(path) = paths.get(index) else { break };
                let result = inspect(path);
                results.lock().unwrap().push((index, result));
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_unstable_by_key(|(index, _)| *index);
    let mut fleet = Fleet { repositories: Vec::new(), errors: Vec::new() };
    for (_, (_, result)) in paths.into_iter().zip(results) {
        fleet.repositories.push(result);
    }
    fleet
}

fn inspect(path: &Path) -> Repository {
    Repository {
        path: path.to_owned(),
        head: head(path),
        status: status(path),
        latest_commit: activity::latest_commit(path),
        activity: activity::activity(path),
        branches: branches(path),
        remotes: remotes(path),
        stash_count: stashes(path).map(|items| items.len()),
        upstream: upstream(path),
    }
}

fn walk(path: &Path, depth: usize, options: &DiscoveryOptions, result: &mut Discovery) {
    let marker = path.join(".git");
    let is_repository = match fs::symlink_metadata(&marker) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            fs::metadata(&marker).map(|target| target.is_dir() || target.is_file())
        }
        Ok(metadata) => Ok(metadata.is_dir() || metadata.is_file()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
    match is_repository {
        Ok(true) => {
            result.repositories.push(path.to_owned());
            return;
        }
        Err(error) => {
            result.errors.push(DiscoveryError { path: path.to_owned(), error });
            return;
        }
        _ => {}
    }
    if depth == options.max_depth { return; }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => { result.errors.push(DiscoveryError { path: path.to_owned(), error }); return; }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => { result.errors.push(DiscoveryError { path: path.to_owned(), error }); continue; }
        };
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') || options.exclude_dirs.contains(&name) { continue; }
        let child = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_symlink() => {
                if let Err(error) = fs::metadata(&child) {
                    result.errors.push(DiscoveryError { path: child, error });
                }
            }
            Ok(kind) if kind.is_dir() => walk(&child, depth + 1, options, result),
            Ok(_) => {},
            Err(error) => result.errors.push(DiscoveryError { path: child, error }),
        }
    }
}
