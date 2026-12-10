use std::io;
use std::path::Path;
use std::process::Command;

use crate::git::output;

/// Metadata for the commit currently checked out at HEAD.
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
    let id = fields.next().filter(|s| !s.is_empty()).ok_or_else(invalid)?.to_owned();
    let author_time = fields.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    let author_name = fields.next().ok_or_else(invalid)?.to_owned();
    let author_email = fields.next().ok_or_else(invalid)?.to_owned();
    let subject = fields.next().ok_or_else(invalid)?.to_owned();
    if fields.next().is_some() { return Err(invalid()); }
    Ok(Commit { id, author_time, author_name, author_email, subject })
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Git commit metadata")
}
