use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use fleet_actions::fetch::Fetch;
use fleet_watch::MonitoredRepository;

use crate::config::Config;

const MAX_RUNNING: usize = 4;
const TIMEOUT: Duration = Duration::from_secs(120);

pub(super) struct AutoFetch {
    interval: Duration,
    attempts: HashMap<PathBuf, Attempt>,
}

enum Attempt {
    Running { fetch: Fetch, started: Instant },
    Finished { at: Instant, failed: bool },
}

impl AutoFetch {
    pub(super) fn new(config: &Config) -> Option<Self> {
        config.auto_fetch.then(|| Self {
            interval: Duration::from_secs(u64::from(config.fetch_interval_minutes.get()) * 60),
            attempts: HashMap::new(),
        })
    }

    pub(super) fn tick(&mut self, repos: &[MonitoredRepository], now: Instant) {
        let mut running = 0;
        self.attempts.retain(|_, attempt| match attempt {
            Attempt::Running { fetch, started } => {
                let failed = match fetch.try_wait() {
                    Ok(None) if now.duration_since(*started) < TIMEOUT => {
                        running += 1;
                        return true;
                    }
                    Ok(Some(status)) => !status.success(),
                    Ok(None) | Err(_) => true,
                };
                *attempt = Attempt::Finished { at: now, failed };
                true
            }
            Attempt::Finished { at, .. } => now.duration_since(*at) < self.interval,
        });

        for repo in repos {
            if running == MAX_RUNNING {
                break;
            }
            let key = fetch_key(repo);
            if !eligible(repo) || self.attempts.contains_key(key) {
                continue;
            }
            let attempt = match Fetch::start(&repo.path, true) {
                Ok(fetch) => {
                    running += 1;
                    Attempt::Running {
                        fetch,
                        started: now,
                    }
                }
                Err(_) => Attempt::Finished {
                    at: now,
                    failed: true,
                },
            };
            self.attempts.insert(key.to_owned(), attempt);
        }
    }

    pub(super) fn failed(&self, repo: &MonitoredRepository) -> bool {
        eligible(repo)
            && matches!(
                self.attempts.get(fetch_key(repo)),
                Some(Attempt::Finished { failed: true, .. })
            )
    }
}

fn fetch_key(repo: &MonitoredRepository) -> &Path {
    let Some(group) = &repo.worktrees else {
        return &repo.path;
    };
    // Git lists the main checkout first. Keep its schedule when a linked
    // checkout is added, but only run fetch in a monitored working tree.
    match &group.entries {
        Ok(trees) => &trees[0].path,
        Err(_) => &group.common_dir,
    }
}

fn eligible(repo: &MonitoredRepository) -> bool {
    !repo.stale && repo.summary.remotes.as_ref().is_ok_and(|r| !r.is_empty())
}
