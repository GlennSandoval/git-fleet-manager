use std::{
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Command,
    sync::{atomic::{AtomicUsize, Ordering}, mpsc, Arc},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use fleet_core::{DiscoveryOptions, RepositoryId, RootConfig};
use fleet_watch::{Monitor, MonitorSnapshot};

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);
const TIMEOUT: Duration = Duration::from_secs(10);
const LONG_INTERVAL: Duration = Duration::from_secs(60 * 60);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "fleet-watch-{}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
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

fn root(path: &Path) -> RootConfig {
    RootConfig {
        id: "root".into(),
        path: path.to_owned(),
        options: DiscoveryOptions { max_depth: 3, exclude_dirs: Vec::new() },
    }
}

fn start(path: &Path, interval: Duration) -> Monitor {
    Monitor::start(vec![root(path)], NonZeroUsize::MIN, interval).unwrap()
}

fn id(path: &str) -> RepositoryId {
    RepositoryId { root_id: "root".into(), relative_path: path.into() }
}

fn wait_for(monitor: &Monitor, description: &str, condition: impl Fn(&MonitorSnapshot) -> bool) -> MonitorSnapshot {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let snapshot = monitor.snapshot();
        if condition(&snapshot) {
            return snapshot;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for {description}");
        thread::park_timeout(remaining.min(Duration::from_millis(20)));
    }
}

#[test]
fn initial_scan_is_synchronous_and_filesystem_events_update_known_repository() {
    let temp = TempRoot::new();
    let first = temp.0.join("first");
    let second = temp.0.join("second");
    init(&first);
    init(&second);
    let monitor = start(&temp.0, LONG_INTERVAL);

    let initial = monitor.snapshot();
    assert!(initial.errors.is_empty(), "{:?}", initial.errors);
    assert_eq!(initial.repositories.len(), 2);
    let a = initial.repositories.iter().find(|repo| repo.id == id("first")).unwrap();
    let b = initial.repositories.iter().find(|repo| repo.id == id("second")).unwrap();
    assert_eq!(a.path, first);
    assert!(!a.stale);
    assert!(a.error.is_none());
    assert!(a.summary.status.as_ref().unwrap().is_clean());
    assert!(a.last_change.is_none());
    let copy = monitor.snapshot();
    let copied_a = copy.repositories.iter().find(|repo| repo.id == a.id).unwrap();
    assert!(Arc::ptr_eq(&a.summary, &copied_a.summary));

    // No explicit refresh and a long reconciliation interval: only a real
    // notification can account for the update within the deadline.
    fs::write(first.join("new.txt"), "change").unwrap();
    let updated = wait_for(&monitor, "working-tree notification", |snapshot| {
        snapshot.repositories.iter().any(|repo| {
            repo.id == id("first") && !repo.stale && repo.summary.status.as_ref()
                .is_ok_and(|status| status.untracked.contains(&PathBuf::from("new.txt")))
        })
    });
    let changed = updated.repositories.iter().find(|repo| repo.id == a.id).unwrap();
    let unchanged = updated.repositories.iter().find(|repo| repo.id == b.id).unwrap();
    assert!(changed.observed_at >= a.observed_at);
    assert!(Arc::ptr_eq(&unchanged.summary, &b.summary), "an event in one repository should not re-inspect the other");
    assert!(a.summary.status.as_ref().unwrap().is_clean(), "older snapshots must remain unchanged");
    assert!(unchanged.last_change.is_none());
    let first_change = changed.last_change.unwrap();
    fs::write(first.join("new.txt"), "second save").unwrap();
    wait_for(&monitor, "edit to an already untracked file", |snapshot| {
        snapshot.repositories.iter().any(|repo| repo.id == a.id
            && repo.last_change.is_some_and(|at| at > first_change))
    });
}

#[test]
fn registered_checkouts_stay_inside_roots_and_nested_edits_reach_their_own_row() {
    let temp = TempRoot::new();
    let main = temp.0.join("project");
    let sibling = temp.0.join("sibling");
    let nested = main.join(".trees/nested checkout");
    let outside = temp.0.join("outside");
    let replaced = main.join(".trees/replaced");
    init(&main);
    let git = |args: &[&str]| {
        let output = Command::new("git").arg("-C").arg(&main)
            .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    };
    git(&["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-qm", "initial", "--allow-empty"]);
    for path in [&sibling, &nested, &outside, &replaced] {
        git(&["worktree", "add", "-q", "--detach", path.to_str().unwrap()]);
    }
    fs::remove_dir_all(&replaced).unwrap();
    init(&replaced);
    let mut primary = root(&main);
    primary.options.max_depth = 0;
    let mut other = root(&sibling);
    other.id = "second".into();
    let monitor = Monitor::start_with_worktrees(vec![primary, other], NonZeroUsize::MIN, LONG_INTERVAL).unwrap();
    let snapshot = monitor.snapshot();
    let repos = &snapshot.repositories;
    assert_eq!(repos.iter().map(|repo| &repo.path).collect::<Vec<_>>(), [&main, &nested, &sibling]);
    assert_eq!(repos[1].id, id(".trees/nested checkout"));
    assert_eq!(repos[2].id.root_id, "second");
    let group = repos[0].worktrees.as_ref().unwrap();
    assert!(group.entries.as_ref().unwrap().iter().any(|tree| tree.path == outside));
    assert!(repos.iter().all(|repo| Arc::ptr_eq(repo.worktrees.as_ref().unwrap(), group)));

    fs::write(nested.join("edit.txt"), "local edit").unwrap();
    wait_for(&monitor, "nested checkout edit", |snapshot| {
        snapshot.repositories.iter().any(|repo| repo.path == nested && repo.last_change.is_some()
            && repo.worktrees.is_some() && repo.summary.status.as_ref().is_ok_and(|status| {
                status.untracked == [PathBuf::from("edit.txt")]
            }))
    });
    git(&["worktree", "remove", "--force", nested.to_str().unwrap()]);
    monitor.refresh();
    wait_for(&monitor, "removed checkout", |snapshot| {
        snapshot.repositories.len() == 2 && snapshot.repositories.iter().all(|repo| {
            repo.path != nested && repo.worktrees.as_ref().unwrap().entries.as_ref().unwrap()
                .iter().all(|tree| tree.path != nested)
        })
    });
}

#[test]
fn rescanning_a_dirty_repository_is_not_activity_but_switching_branch_is() {
    let temp = TempRoot::new();
    init(&temp.0);
    fs::write(temp.0.join("existing"), "before monitoring").unwrap();
    let monitor = start(&temp.0, LONG_INTERVAL);
    let initial = monitor.snapshot();
    monitor.refresh();
    let refreshed = wait_for(&monitor, "manual rescan", |snapshot| {
        !Arc::ptr_eq(&initial.repositories[0].summary, &snapshot.repositories[0].summary)
    });
    assert!(refreshed.repositories[0].last_change.is_none());

    let output = Command::new("git").arg("-C").arg(&temp.0)
        .args(["symbolic-ref", "HEAD", "refs/heads/watch-test"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    monitor.refresh();
    wait_for(&monitor, "branch activity", |snapshot| snapshot.repositories[0].last_change.is_some());
}

#[test]
fn failed_inspection_retains_last_good_summary_and_recovers() {
    let temp = TempRoot::new();
    let repo = temp.0.join("repo");
    init(&repo);
    let monitor = start(&temp.0, LONG_INTERVAL);
    let initial = monitor.snapshot();
    let good = initial.repositories.iter().find(|item| item.id == id("repo")).unwrap();
    assert!(!good.stale);
    let head_path = repo.join(".git/HEAD");
    let head = fs::read(&head_path).unwrap();

    fs::write(&head_path, "not a valid HEAD\n").unwrap();
    let _ = monitor.refresh();
    let failed = wait_for(&monitor, "failed repository inspection", |snapshot| {
        snapshot.repositories.iter().any(|item| item.id == id("repo") && item.stale && item.error.is_some())
    });
    let stale = failed.repositories.iter().find(|item| item.id == id("repo")).unwrap();
    assert!(Arc::ptr_eq(&stale.summary, &good.summary));
    assert!(stale.summary.status.is_ok());
    assert!(stale.summary.head.is_ok());

    fs::write(&head_path, head).unwrap();
    let _ = monitor.refresh();
    let recovered = wait_for(&monitor, "repository recovery", |snapshot| {
        snapshot.repositories.iter().any(|item| item.id == id("repo") && !item.stale && item.error.is_none())
    });
    let recovered = recovered.repositories.iter().find(|item| item.id == id("repo")).unwrap();
    assert!(recovered.observed_at >= good.observed_at);
}

#[test]
fn reconciliation_removes_a_repository_after_complete_discovery() {
    let temp = TempRoot::new();
    let repo = temp.0.join("repo");
    init(&repo);
    let monitor = start(&temp.0, LONG_INTERVAL);
    assert!(monitor.snapshot().repositories.iter().any(|item| item.id == id("repo")));

    fs::remove_dir_all(&repo).unwrap();
    let _ = monitor.refresh();
    let snapshot = wait_for(&monitor, "deleted repository removal", |snapshot| {
        snapshot.errors.is_empty() && snapshot.repositories.iter().all(|item| item.id != id("repo"))
    });
    assert!(snapshot.repositories.is_empty());
}

#[test]
fn periodic_reconciliation_recovers_after_root_disappears_and_is_replaced() {
    let temp = TempRoot::new();
    let root_path = temp.0.join("watched");
    let moved_path = temp.0.join("moved-away");
    init(&root_path.join("old"));
    let monitor = start(&root_path, Duration::from_millis(150));
    let initial = monitor.snapshot();
    let old = initial.repositories.iter().find(|item| item.id == id("old")).unwrap();
    assert!(!old.stale);

    fs::rename(&root_path, &moved_path).unwrap();
    let _ = monitor.refresh();
    let incomplete = wait_for(&monitor, "inaccessible root", |snapshot| {
        !snapshot.errors.is_empty() && snapshot.repositories.iter().any(|item| item.id == id("old") && item.stale)
    });
    let stale = incomplete.repositories.iter().find(|item| item.id == id("old")).unwrap();
    assert!(Arc::ptr_eq(&stale.summary, &old.summary));

    // The old watch is attached to the moved directory, not this replacement.
    // No manual refresh is issued after creating the new repository.
    init(&root_path.join("new"));
    let recovered = wait_for(&monitor, "periodic discovery of replacement root", |snapshot| {
        snapshot.errors.is_empty()
            && snapshot.repositories.iter().all(|item| item.id != id("old"))
            && snapshot.repositories.iter().any(|item| item.id == id("new") && !item.stale)
    });
    assert_eq!(recovered.repositories.len(), 1);
}

#[test]
fn rejects_zero_interval_and_drop_stops_the_worker() {
    let temp = TempRoot::new();
    assert!(Monitor::start(vec![root(&temp.0)], NonZeroUsize::MIN, Duration::ZERO).is_err());
    let monitor = start(&temp.0, LONG_INTERVAL);
    let (sent, received) = mpsc::channel();
    thread::spawn(move || {
        drop(monitor);
        sent.send(()).unwrap();
    });
    received.recv_timeout(TIMEOUT).expect("dropping a monitor must stop its worker without waiting for the reconciliation interval");
}
