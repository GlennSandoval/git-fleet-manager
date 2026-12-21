use std::{
    collections::HashMap,
    path::PathBuf,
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
            if !eligible(repo) || self.attempts.contains_key(&repo.path) {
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
            self.attempts.insert(repo.path.clone(), attempt);
        }
    }

    pub(super) fn failed(&self, repo: &MonitoredRepository) -> bool {
        eligible(repo)
            && matches!(
                self.attempts.get(&repo.path),
                Some(Attempt::Finished { failed: true, .. })
            )
    }
}

fn eligible(repo: &MonitoredRepository) -> bool {
    !repo.stale && repo.summary.remotes.as_ref().is_ok_and(|r| !r.is_empty())
}
