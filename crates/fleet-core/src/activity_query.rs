use std::io;
use std::path::Path;
use std::process::Command;

use crate::commit::Commit;
use crate::git::output;

/// Filters for commit activity. All supplied filters must match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivityQuery {
    /// Exact, case-sensitive raw author email, without mailmap canonicalisation.
    pub author_email: Option<String>,
    /// Inclusive lower bound on committer time, in Unix seconds.
    pub since: Option<i64>,
    /// Exclusive upper bound on committer time, in Unix seconds.
    pub until: Option<i64>,
}

/// A commit and its committer timestamp in Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityCommit {
    pub commit: Commit,
    pub committer_time: i64,
}

/// Query non-merge commits reachable from all refs in Git traversal order.
///
/// Author email matches literally and case-sensitively; time bounds apply to
/// committer timestamps as `[since, until)`. Missing bounds are unbounded, and
/// `since > until` is invalid. Filtering happens after traversal, without Git
/// date pruning. A repository without refs returns an empty list. Shallow
/// repositories are rejected because their history may be incomplete.
///
/// Git failures, oversized output, and invalid or non-UTF-8 metadata return an
/// error rather than partial results. Git must be available on PATH. Repository
/// validation and traversal are separate operations, not an atomic snapshot.
pub fn query_activity(path: impl AsRef<Path>, query: &ActivityQuery) -> io::Result<Vec<ActivityCommit>> {
    if matches!((query.since, query.until), (Some(since), Some(until)) if since > until) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "since must not exceed until"));
    }

    let path = path.as_ref();
    let mut command = Command::new("git");
    command.arg("-C").arg(path)
        .args(["rev-parse", "--is-shallow-repository"])
        .env("GIT_TERMINAL_PROMPT", "0");
    match output(&mut command, "rev-parse")?.as_slice() {
        b"false\n" => {}
        b"true\n" => return Err(io::Error::other("cannot query activity in a shallow repository")),
        _ => return Err(invalid()),
    }

    let mut command = Command::new("git");
    command.arg("-C").arg(path)
        .args(["log", "--all", "--no-merges", "-z", "--format=%H%x00%at%x00%an%x00%ae%x00%s%x00%ct"])
        .env("GIT_TERMINAL_PROMPT", "0");
    let bytes = output(&mut command, "log")?;
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let records = text.strip_suffix('\0').ok_or_else(invalid)?;
    let mut fields = records.split('\0');
    let mut commits = Vec::new();
    while let Some(id) = fields.next() {
        if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let author_time = fields.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
        let author_name = fields.next().ok_or_else(invalid)?;
        let author_email = fields.next().ok_or_else(invalid)?;
        let subject = fields.next().ok_or_else(invalid)?;
        let committer_time = fields.next().ok_or_else(invalid)?.parse::<i64>().map_err(|_| invalid())?;
        if query.author_email.as_deref().is_some_and(|email| email != author_email)
            || query.since.is_some_and(|since| committer_time < since)
            || query.until.is_some_and(|until| committer_time >= until)
        {
            continue;
        }
        commits.push(ActivityCommit {
            commit: Commit {
                id: id.to_owned(),
                author_time,
                author_name: author_name.to_owned(),
                author_email: author_email.to_owned(),
                subject: subject.to_owned(),
            },
            committer_time,
        });
    }
    Ok(commits)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Git activity metadata")
}
