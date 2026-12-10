use std::io;
use std::path::Path;
use std::process::Command;

use crate::git::output;

/// Metadata for a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// Full Git object ID.
    pub id: String,
    /// Author timestamp in seconds since the Unix epoch.
    pub author_time: i64,
    pub author_name: String,
    pub author_email: String,
    /// Git's single-line commit subject.
    pub subject: String,
}

/// Read the commit at HEAD without changing the repository.
///
/// Returns an error if HEAD has no commit, the repository is inaccessible, or
/// Git returns invalid or non-UTF-8 metadata. Git must be available on PATH.
pub fn head_commit(path: impl AsRef<Path>) -> io::Result<Commit> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path.as_ref())
        .args(["show", "-s", "--format=%H%x00%at%x00%an%x00%ae%x00%s", "HEAD"])
        .env("GIT_TERMINAL_PROMPT", "0");
    let bytes = output(&mut command, "show")?;
    let text = std::str::from_utf8(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let text = text.strip_suffix('\n').ok_or_else(invalid)?;
    let mut fields = text.split('\0');
    let commit = parse_commit(&mut fields)?;
    if fields.next().is_some() { return Err(invalid()); }
    Ok(commit)
}

/// Read at most `limit` commits reachable from HEAD, newest first.
///
/// Returns an empty list for a zero limit. A repository with an unborn HEAD
/// returns an error for a nonzero limit. Metadata must be valid UTF-8.
pub fn recent_commits(path: impl AsRef<Path>, limit: usize) -> io::Result<Vec<Commit>> {
    if limit == 0 { return Ok(Vec::new()); }
    let mut command = Command::new("git");
    command.arg("-C").arg(path.as_ref())
        .args(["log", "-z", "--format=%H%x00%at%x00%an%x00%ae%x00%s"])
        .arg(format!("-{limit}")).arg("HEAD")
        .env("GIT_TERMINAL_PROMPT", "0");
    let bytes = output(&mut command, "log")?;
    let text = std::str::from_utf8(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let text = text.strip_suffix('\0').ok_or_else(invalid)?;
    let mut fields = text.split('\0').peekable();
    let mut commits = Vec::new();
    while fields.peek().is_some() {
        commits.push(parse_commit(&mut fields)?);
    }
    Ok(commits)
}

fn parse_commit<'a>(fields: &mut impl Iterator<Item = &'a str>) -> io::Result<Commit> {
    let id = fields.next().filter(|s| !s.is_empty()).ok_or_else(invalid)?.to_owned();
    let author_time = fields.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    let author_name = fields.next().ok_or_else(invalid)?.to_owned();
    let author_email = fields.next().ok_or_else(invalid)?.to_owned();
    let subject = fields.next().ok_or_else(invalid)?.to_owned();
    Ok(Commit { id, author_time, author_name, author_email, subject })
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Git commit metadata")
}
