use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::commit::{head_commit, Commit};
use crate::git::output;

const WEEK_SECONDS: i64 = 7 * 24 * 60 * 60;

/// Commit activity reachable from HEAD, including merge commits.
///
/// Contributors are distinct, case-sensitive raw author email addresses,
/// without mailmap canonicalisation. Buckets use committer timestamps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    /// Number of commits reachable from HEAD.
    pub total_commits: usize,
    /// Number of distinct author email addresses reachable from HEAD.
    pub contributor_count: usize,
    /// Seven consecutive rolling weeks, ordered from oldest to newest.
    pub weekly_activity: [ActivityBucket; 7],
}

/// A half-open interval of committer timestamps in Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityBucket {
    /// Inclusive start of the interval.
    pub start: i64,
    /// Exclusive end of the interval.
    pub end: i64,
    /// Number of reachable commits with a committer timestamp in the interval.
    pub commits: usize,
}

pub(crate) fn activity(path: &Path) -> io::Result<Activity> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)
        .map_err(|error| io::Error::other(format!("system clock before Unix epoch: {error}")))?;
    let end = i64::try_from(now.as_secs()).ok().and_then(|seconds| seconds.checked_add(1))
        .ok_or_else(|| io::Error::other("system clock out of range"))?;
    let mut activity = Activity {
        total_commits: 0,
        contributor_count: 0,
        weekly_activity: std::array::from_fn(|index| {
            let end = end - (6 - index as i64) * WEEK_SECONDS;
            ActivityBucket { start: end - WEEK_SECONDS, end, commits: 0 }
        }),
    };

    if is_unborn(path)? {
        return Ok(activity);
    }

    let mut command = Command::new("git");
    command.arg("-C").arg(path)
        .args(["log", "-z", "--format=%ct%x00%ae", "HEAD"])
        .env("GIT_TERMINAL_PROMPT", "0");
    let bytes = output(&mut command, "log")?;
    let records = bytes.strip_suffix(&[0]).ok_or_else(invalid)?;
    let mut fields = records.split(|byte| *byte == 0);
    let mut contributors = HashSet::new();
    while let Some(timestamp) = fields.next() {
        let email = fields.next().ok_or_else(invalid)?;
        let timestamp: i64 = std::str::from_utf8(timestamp).map_err(|_| invalid())?
            .parse().map_err(|_| invalid())?;
        activity.total_commits += 1;
        contributors.insert(email);
        if let Some(bucket) = activity.weekly_activity.iter_mut()
            .find(|bucket| timestamp >= bucket.start && timestamp < bucket.end)
        {
            bucket.commits += 1;
        }
    }
    activity.contributor_count = contributors.len();
    Ok(activity)
}

pub(crate) fn latest_commit(path: &Path) -> io::Result<Option<Commit>> {
    if is_unborn(path)? {
        Ok(None)
    } else {
        head_commit(path).map(Some)
    }
}

fn is_unborn(path: &Path) -> io::Result<bool> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path)
        .args(["status", "--porcelain=v2", "--branch", "--untracked-files=no"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    let bytes = output(&mut command, "status")?;
    let oid = bytes.split(|byte| *byte == b'\n')
        .find_map(|line| line.strip_prefix(b"# branch.oid "))
        .ok_or_else(invalid)?;
    if oid == b"(initial)" {
        Ok(true)
    } else if matches!(oid.len(), 40 | 64) && oid.iter().all(u8::is_ascii_hexdigit) {
        Ok(false)
    } else {
        Err(invalid())
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Git activity metadata")
}
