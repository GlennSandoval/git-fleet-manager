//! Core functionality for working with fleets of local Git repositories.

mod git;
mod submodule;
pub use submodule::{submodules, Submodule, SubmoduleCheckout};
mod fleet_roots;
pub use fleet_roots::{scan_roots, IdentifiedRepository, MultiRootFleet, RepositoryId, RootConfig, RootDiscoveryError};
mod activity;
pub use activity::{Activity, ActivityBucket};
mod activity_query;
pub use activity_query::{query_activity, ActivityCommit, ActivityQuery};
mod tags;
pub use tags::{tags, Tag};
mod worktree;
pub use worktree::{worktrees, Worktree};
mod root;
pub use root::repository_root;
mod diff;
 pub use diff::{diff, diff_path, diff_untracked_path, external_diff_path, DiffKind};
mod remotes;
pub use remotes::{remotes, Remote};
mod stash;
pub use stash::{stashes, Stash};
mod branches;
pub use branches::{branches, Branch};
mod branch_analysis;
pub use branch_analysis::{analyse_branches, BranchAnalysis, BranchPolicy, MergeState};
mod commit;
pub use commit::{head_commit, recent_commits, Commit};
mod snapshot;
pub use snapshot::{Snapshot, SnapshotError, TreeEntry, TreeEntryKind};
mod upstream;
pub use upstream::{upstream, Upstream};
mod tracked;
pub use tracked::tracked_paths;
mod head;
pub use head::{head, Head};
mod status;
pub use status::{Status, status};
mod discovery;
pub use discovery::{browse_directory, discover, discover_with_options, BrowseEntry, BrowseEntryKind, Discovery, DiscoveryError, DiscoveryOptions};

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
    /// Wall-clock time when repository inspection completed, not an atomic
    /// observation time for the individual fields. Discovery, if any, precedes it.
    pub observed_at: SystemTime,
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
        let repositories = paths.iter().map(|path| inspect(path)).collect();
        return Fleet { repositories, errors: Vec::new(), observed_at: SystemTime::now() };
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
    let repositories = results.into_iter().map(|(_, result)| result).collect();
    Fleet { repositories, errors: Vec::new(), observed_at: SystemTime::now() }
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

