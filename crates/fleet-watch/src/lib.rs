use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Component, Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use fleet_core::{inspect_repositories, scan_roots, IdentifiedRepository, MultiRootFleet, Repository, RepositoryId, RootConfig, Worktree};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// Git registrations shared by checkouts of the same repository.
#[derive(Debug)]
pub struct WorktreeGroup {
    /// Canonical Git metadata directory shared by the checkouts.
    pub common_dir: PathBuf,
    /// Git's complete list, including bare, missing and out-of-root paths.
    /// Only entries present in the monitor snapshot are monitored checkouts.
    pub entries: io::Result<Vec<Worktree>>,
}

/// A repository's most recent usable summary and observation state.
///
/// A stale summary is retained after a failed query or incomplete discovery;
/// its error explains why it may no longer reflect the repository.
#[derive(Debug, Clone)]
pub struct MonitoredRepository {
    pub id: RepositoryId,
    pub path: PathBuf,
    pub summary: Arc<Repository>,
    /// Available with [`Monitor::start_with_worktrees`] for repositories with
    /// linked checkouts or a failed registration query.
    pub worktrees: Option<Arc<WorktreeGroup>>,
    pub observed_at: SystemTime,
    /// Last local change seen by this monitor, not the time of the last scan.
    /// Tracks HEAD, staged and working-tree paths, and edits to already dirty files.
    pub last_change: Option<Instant>,
    pub stale: bool,
    pub error: Option<String>,
}

/// A point-in-time copy of monitor state. Repository summaries are shared.
#[derive(Debug, Clone, Default)]
pub struct MonitorSnapshot {
    pub repositories: Vec<MonitoredRepository>,
    pub errors: Vec<String>,
    pub watcher_error: Option<String>,
}

/// Background filesystem monitoring with periodic reconciliation.
///
/// Dropping the monitor stops its worker and waits for it to exit.
pub struct Monitor {
    snapshot: Arc<Mutex<MonitorSnapshot>>,
    sender: mpsc::Sender<Message>,
    worker: Option<JoinHandle<()>>,
}

enum Message {
    Event(notify::Result<Event>),
    Refresh,
    Shutdown,
}

impl Monitor {
    /// Validate the roots and synchronously perform the initial scan.
    ///
    /// Invalid roots and a zero reconciliation interval are errors. Watcher
    /// failures are reported in snapshots and retried during reconciliation.
    pub fn start(
        roots: Vec<RootConfig>,
        workers: NonZeroUsize,
        reconcile_interval: Duration,
    ) -> io::Result<Self> {
        Self::start_inner(roots, workers, reconcile_interval, false)
    }

    /// Start monitoring and include registered working trees inside the roots.
    ///
    /// Normal discovery finds the initial repositories. Their registered
    /// checkouts can be nested, hidden or beyond the discovery depth. Bare
    /// repositories and paths outside the canonical roots are not added.
    pub fn start_with_worktrees(
        roots: Vec<RootConfig>,
        workers: NonZeroUsize,
        reconcile_interval: Duration,
    ) -> io::Result<Self> {
        Self::start_inner(roots, workers, reconcile_interval, true)
    }

    fn start_inner(
        roots: Vec<RootConfig>,
        workers: NonZeroUsize,
        reconcile_interval: Duration,
        include_worktrees: bool,
    ) -> io::Result<Self> {
        if reconcile_interval.is_zero() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "reconciliation interval must be nonzero"));
        }
        let fleet = scan_roots(&roots, workers)?;
        let mut state = State { roots: fleet.roots.clone(), snapshot: MonitorSnapshot::default(), include_worktrees };
        state.apply_scan(fleet, workers);
        let (sender, receiver) = mpsc::channel();
        let watcher = register_watcher(&state.roots, &sender, &mut state.snapshot);
        let snapshot = Arc::new(Mutex::new(state.snapshot.clone()));
        let shared = Arc::clone(&snapshot);
        let event_sender = sender.clone();
        let worker = thread::Builder::new().name("fleet-watch".into()).spawn(move || {
            run(roots, workers, reconcile_interval, state, watcher, event_sender, receiver, shared);
        })?;
        Ok(Self { snapshot, sender, worker: Some(worker) })
    }

    /// Copy the current state without copying repository summaries.
    pub fn snapshot(&self) -> MonitorSnapshot {
        self.snapshot.lock().unwrap().clone()
    }

    /// Request an asynchronous full reconciliation.
    pub fn refresh(&self) {
        let _ = self.sender.send(Message::Refresh);
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.sender.send(Message::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct State {
    // The canonical roots from the previous successful validation determine
    // whether identities from another scan are comparable.
    roots: Vec<RootConfig>,
    snapshot: MonitorSnapshot,
    include_worktrees: bool,
}

impl State {
    fn apply_scan(&mut self, mut fleet: MultiRootFleet, workers: NonZeroUsize) {
        let mut groups = if self.include_worktrees {
            include_registered(&mut fleet, workers)
        } else {
            HashMap::new()
        };
        let previous_roots: HashMap<_, _> = self.roots.iter().map(|r| (&r.id, &r.path)).collect();
        let changed: HashSet<String> = fleet.roots.iter()
            .filter(|r| previous_roots.get(&r.id).is_some_and(|path| *path != &r.path))
            .map(|r| r.id.clone()).collect();
        let mut incomplete: HashMap<String, Vec<String>> = HashMap::new();
        for error in fleet.errors {
            let message = format!("{}: {}: {}", error.root_id, error.error.path.display(), error.error.error);
            incomplete.entry(error.root_id).or_default().push(message);
        }
        for root_id in &changed {
            incomplete.entry(root_id.clone()).or_default().push(format!("{root_id}: root resolved to a different directory"));
        }
        let mut errors: Vec<_> = incomplete.values().flatten().cloned().collect();
        errors.sort();
        self.snapshot.errors = errors;
        let mut previous: HashMap<_, _> = self.snapshot.repositories.drain(..).map(|repo| (repo.id.clone(), repo)).collect();
        let mut repositories = Vec::with_capacity(fleet.repositories.len().max(previous.len()));
        for identified in fleet.repositories {
            let id = identified.id;
            if changed.contains(&id.root_id) {
                continue;
            }
            let old = previous.remove(&id);
            let root_error = incomplete.get(&id.root_id).map(|messages| messages.join("; "));
            let mut repo = observation(id, identified.repository, old, root_error);
            repo.worktrees = groups.remove(&repo.path);
            repositories.push(repo);
        }
        for (_, mut repo) in previous {
            if let Some(messages) = incomplete.get(&repo.id.root_id) {
                repo.stale = true;
                repo.error = Some(messages.join("; "));
                repositories.push(repo);
            }
        }
        repositories.sort_by(|a, b| a.id.root_id.cmp(&b.id.root_id).then_with(|| a.id.relative_path.cmp(&b.id.relative_path)));
        self.snapshot.repositories = repositories;
        self.roots = fleet.roots;
    }

    fn scan_failed(&mut self, error: io::Error) {
        let message = format!("reconciliation failed: {error}");
        self.snapshot.errors = vec![message.clone()];
        for repository in &mut self.snapshot.repositories {
            repository.stale = true;
            repository.error = Some(message.clone());
        }
    }

    fn inspect(&mut self, ids: &HashSet<RepositoryId>, workers: NonZeroUsize) {
        let paths = self.snapshot.repositories.iter().filter(|repo| ids.contains(&repo.id))
            .map(|repo| repo.path.clone()).collect();
        let results = inspect_repositories(paths, workers).repositories;
        let mut results = results.into_iter();
        for repo in &mut self.snapshot.repositories {
            if ids.contains(&repo.id) {
                if let Some(result) = results.next() {
                    let old = repo.clone();
                    // A targeted inspection cannot repair incomplete discovery.
                    let discovery_error = if self.snapshot.errors.is_empty() { None } else {
                        Some(self.snapshot.errors.join("; "))
                    };
                    *repo = observation(old.id.clone(), result, Some(old), discovery_error);
                }
            }
        }
    }
}

fn observation(id: RepositoryId, repository: Repository, mut old: Option<MonitoredRepository>, discovery_error: Option<String>) -> MonitoredRepository {
    let query_error = repository_error(&repository);
    let error = match (query_error, discovery_error) {
        (Some(a), Some(b)) => Some(format!("{a}; {b}")),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    };
    if error.is_some() {
        if let Some(mut old) = old.take() {
            old.stale = true;
            old.error = error;
            return old;
        }
    }
    let observed_at = old.as_ref().map_or_else(SystemTime::now, |previous| SystemTime::now().max(previous.observed_at));
    let last_change = old.as_ref().and_then(|previous| {
        let before = &previous.summary;
        if !previous.stale && (before.head.as_ref().ok() != repository.head.as_ref().ok()
            || before.latest_commit.as_ref().ok() != repository.latest_commit.as_ref().ok()
            || before.status.as_ref().ok() != repository.status.as_ref().ok())
        {
            Some(Instant::now())
        } else {
            previous.last_change
        }
    });
    MonitoredRepository {
        id,
        path: repository.path.clone(),
        summary: Arc::new(repository),
        worktrees: old.and_then(|repo| repo.worktrees),
        observed_at,
        last_change,
        stale: error.is_some(),
        error,
    }
}

fn repository_error(repository: &Repository) -> Option<String> {
    let mut errors = Vec::new();
    macro_rules! check {
        ($field:ident) => {
            if let Err(error) = &repository.$field {
                errors.push(format!("{}: {error}", stringify!($field)));
            }
        };
    }
    check!(head);
    check!(status);
    check!(latest_commit);
    check!(activity);
    check!(branches);
    check!(remotes);
    check!(stash_count);
    check!(upstream);
    if errors.is_empty() { None } else { Some(errors.join("; ")) }
}

fn register_watcher(roots: &[RootConfig], sender: &mpsc::Sender<Message>, snapshot: &mut MonitorSnapshot) -> Option<RecommendedWatcher> {
    let sender = sender.clone();
    let mut watcher = match notify::recommended_watcher(move |event| { let _ = sender.send(Message::Event(event)); }) {
        Ok(watcher) => watcher,
        Err(error) => {
            snapshot.watcher_error = Some(error.to_string());
            return None;
        }
    };
    let mut errors = Vec::new();
    for root in roots {
        if let Err(error) = watcher.watch(&root.path, RecursiveMode::Recursive) {
            errors.push(format!("{}: {error}", root.path.display()));
        }
    }
    // Linked worktrees can keep their private and common Git metadata outside
    // every configured root.
    let mut metadata_dirs = HashSet::new();
    for repository in &snapshot.repositories {
        for path in metadata_paths(&repository.path) {
            if !roots.iter().any(|root| path.starts_with(&root.path)) {
                metadata_dirs.insert(path);
            }
        }
    }
    for path in metadata_dirs {
        if let Err(error) = watcher.watch(&path, RecursiveMode::Recursive) {
            errors.push(format!("{}: {error}", path.display()));
        }
    }
    errors.sort();
    snapshot.watcher_error = if errors.is_empty() { None } else { Some(errors.join("; ")) };
    // Keep successful registrations even if another root failed. All roots are
    // registered again on the next reconciliation.
    Some(watcher)
}

fn include_registered(fleet: &mut MultiRootFleet, workers: NonZeroUsize) -> HashMap<PathBuf, Arc<WorktreeGroup>> {
    let mut groups = HashMap::new();
    let mut extra = Vec::new();
    let mut identities = Vec::new();
    let discovered: HashSet<_> = fleet.repositories.iter().map(|item| &item.repository.path).collect();
    for item in &fleet.repositories {
        let path = &item.repository.path;
        if groups.contains_key(path) { continue; }
        let Some(common_dir) = metadata_paths(path).pop() else { continue; };
        if !common_dir.join("worktrees").is_dir() { continue; }
        let entries = fleet_core::worktrees(path);
        if entries.as_ref().is_ok_and(|trees| trees.len() < 2) { continue; }
        let group = Arc::new(WorktreeGroup { common_dir, entries });
        groups.insert(path.clone(), Arc::clone(&group));
        let Ok(trees) = &group.entries else { continue; };
        for tree in trees {
            if tree.bare || groups.contains_key(&tree.path) { continue; }
            let Some(root) = fleet.roots.iter().find(|root| tree.path.starts_with(&root.path)) else { continue; };
            // A registration can outlive its checkout, or point at a replacement
            // directory or symlink. Never inspect a different repository there.
            if fs::canonicalize(&tree.path).as_ref().ok() != Some(&tree.path)
                || metadata_paths(&tree.path).last() != Some(&group.common_dir)
            {
                continue;
            }
            groups.insert(tree.path.clone(), Arc::clone(&group));
            if !discovered.contains(&tree.path) {
                let relative_path = tree.path.strip_prefix(&root.path).unwrap().to_owned();
                identities.push(RepositoryId { root_id: root.id.clone(), relative_path });
                extra.push(tree.path.clone());
            }
        }
    }
    if !extra.is_empty() {
        let inspected = inspect_repositories(extra, workers);
        fleet.repositories.extend(identities.into_iter().zip(inspected.repositories)
            .map(|(id, repository)| IdentifiedRepository { id, repository }));
    }
    groups
}

fn metadata_paths(repository: &Path) -> Vec<PathBuf> {
    let dot_git = repository.join(".git");
    let git_dir = if dot_git.is_dir() {
        fs::canonicalize(&dot_git).ok()
    } else {
        fs::read(&dot_git).ok()
            .and_then(|contents| contents.strip_prefix(b"gitdir: ").and_then(path_from_git_file))
            .and_then(|path| fs::canonicalize(repository.join(path)).ok())
    };
    let Some(git_dir) = git_dir else { return Vec::new(); };
    let common_dir = fs::read(git_dir.join("commondir")).ok()
        .and_then(|contents| path_from_git_file(&contents))
        .and_then(|path| fs::canonicalize(git_dir.join(path)).ok());
    let mut paths = vec![git_dir];
    if let Some(common_dir) = common_dir {
        if common_dir != paths[0] {
            paths.push(common_dir);
        }
    }
    paths
}

fn path_from_git_file(contents: &[u8]) -> Option<PathBuf> {
    let contents = contents.strip_suffix(b"\n").unwrap_or(contents);
    let contents = contents.strip_suffix(b"\r").unwrap_or(contents);
    if contents.is_empty() { return None; }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(std::ffi::OsString::from_vec(contents.to_vec())))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(contents.to_vec()).ok().map(PathBuf::from)
    }
}

fn run(
    roots: Vec<RootConfig>,
    workers: NonZeroUsize,
    interval: Duration,
    mut state: State,
    mut watcher: Option<RecommendedWatcher>,
    sender: mpsc::Sender<Message>,
    receiver: mpsc::Receiver<Message>,
    shared: Arc<Mutex<MonitorSnapshot>>,
) {
    let mut last_reconcile = Instant::now();
    loop {
        let timeout = interval.saturating_sub(last_reconcile.elapsed());
        let first = match receiver.recv_timeout(timeout) {
            Ok(message) => Some(message),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let mut full = first.is_none() || last_reconcile.elapsed() >= interval;
        let mut failed_watcher = None;
        let mut ids = HashSet::new();
        let mut stop = false;
        for message in first.into_iter().chain(receiver.try_iter().take(1024)) {
            match message {
                Message::Shutdown => { stop = true; break; }
                Message::Refresh => full = true,
                Message::Event(Err(error)) => {
                    failed_watcher = Some(error.to_string());
                    full = true;
                }
                Message::Event(Ok(event)) => {
                    if !classify_event(&event, &mut state.snapshot.repositories, &mut ids) {
                        full = true;
                    }
                }
            }
        }
        if stop { break; }
        if let Some(error) = failed_watcher {
            state.snapshot.watcher_error = Some(error);
            watcher = None;
        }
        if full {
            match scan_roots(&roots, workers) {
                Ok(fleet) => state.apply_scan(fleet, workers),
                Err(error) => state.scan_failed(error),
            }
            // Re-register after every reconciliation: roots can disappear and
            // reappear without an explicit watcher failure notification.
            drop(watcher.take());
            watcher = register_watcher(&state.roots, &sender, &mut state.snapshot);
            last_reconcile = Instant::now();
        } else if !ids.is_empty() {
            state.inspect(&ids, workers);
        }
        *shared.lock().unwrap() = state.snapshot.clone();
    }
}
// Returns false when discovery is required instead of a targeted query.
fn classify_event(event: &Event, repositories: &mut [MonitoredRepository], ids: &mut HashSet<RepositoryId>) -> bool {
    if event.need_rescan() { return false; }
    if matches!(event.kind, EventKind::Access(_)) { return true; }
    if event.paths.is_empty() { return false; }
    for path in &event.paths {
        if git_lock(path, repositories) { continue; }
        // Root-relative sorting places a nested checkout after its parent.
        let Some(repo) = repositories.iter_mut().rev().find(|repo| path.starts_with(&repo.path)) else { return false; };
        let relative = path.strip_prefix(&repo.path).unwrap();
        if relative.as_os_str().is_empty() || relative.components().next() == Some(Component::Normal(".git".as_ref())) {
            return false;
        }
        // A second save can leave Git's entire list of changed paths unchanged.
        if !repo.stale && repo.summary.status.as_ref().is_ok_and(|status| {
            status.unstaged.iter().chain(&status.untracked).any(|file| file == relative)
        }) {
            repo.last_change = Some(Instant::now());
        }
        ids.insert(repo.id.clone());
    }
    true
}

fn git_lock(path: &Path, repositories: &[MonitoredRepository]) -> bool {
    if !path.file_name().is_some_and(|name| name.to_string_lossy().ends_with(".lock")) {
        return false;
    }
    path.components().any(|component| component == Component::Normal(".git".as_ref()))
        || repositories.iter().any(|repo| metadata_paths(&repo.path).iter().any(|dir| path.starts_with(dir)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_core::{DiscoveryError, DiscoveryOptions, RootDiscoveryError};

    fn failed_repository(path: PathBuf) -> Repository {
        fn failure<T>() -> io::Result<T> { Err(io::Error::other("query failed")) }
        Repository {
            path,
            head: failure(),
            status: failure(),
            latest_commit: failure(),
            activity: failure(),
            branches: failure(),
            remotes: failure(),
            stash_count: failure(),
            upstream: failure(),
        }
    }

    #[test]
    fn incomplete_discovery_keeps_previous_repository() {
        let root = RootConfig { id: "root".into(), path: PathBuf::from("/root"), options: DiscoveryOptions::default() };
        let path = root.path.join("repo");
        let summary = Arc::new(failed_repository(path.clone()));
        let observed_at = SystemTime::now();
        let previous = MonitoredRepository {
            id: RepositoryId { root_id: root.id.clone(), relative_path: PathBuf::from("repo") },
            path,
            summary: Arc::clone(&summary),
            worktrees: None,
            observed_at,
            last_change: None,
            stale: false,
            error: None,
        };
        let mut state = State {
            roots: vec![root.clone()],
            snapshot: MonitorSnapshot { repositories: vec![previous], ..MonitorSnapshot::default() },
            include_worktrees: false,
        };
        state.apply_scan(MultiRootFleet {
            started_at: observed_at,
            finished_at: observed_at,
            roots: vec![root.clone()],
            repositories: Vec::new(),
            errors: vec![RootDiscoveryError {
                root_id: root.id,
                error: DiscoveryError { path: root.path, error: io::Error::other("discovery failed") },
            }],
        }, NonZeroUsize::MIN);
        let repository = &state.snapshot.repositories[0];
        assert!(repository.stale);
        assert!(repository.error.as_ref().unwrap().contains("discovery failed"));
        assert!(Arc::ptr_eq(&repository.summary, &summary));
        assert_eq!(repository.observed_at, observed_at);
        assert!(!state.snapshot.errors.is_empty());
    }

    #[test]
    fn failed_watcher_registration_is_reported() {
        let path = std::env::temp_dir().join(format!(
            "fleet-watch-missing-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let root = RootConfig { id: "root".into(), path, options: DiscoveryOptions::default() };
        let (sender, _receiver) = mpsc::channel();
        let mut snapshot = MonitorSnapshot::default();
        let _watcher = register_watcher(&[root], &sender, &mut snapshot);
        assert!(snapshot.watcher_error.is_some());
    }
}
