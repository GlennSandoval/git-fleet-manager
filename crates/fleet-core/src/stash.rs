use std::io;
use std::path::Path;
use std::process::Command;

use crate::git::output;

/// An entry in the repository's stash reflog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    /// Full object ID of the stash commit.
    pub id: String,
    /// Git's reflog selector, which can change when stashes are added or removed.
    pub selector: String,
    /// Git's stash description.
    pub message: String,
}

/// List stashes in Git's order, newest first, without modifying the repository.
///
/// Returns an empty list when there are no stashes. Failed queries and invalid
/// or non-UTF-8 metadata return an error. Git must be available on PATH.
pub fn stashes(path: impl AsRef<Path>) -> io::Result<Vec<Stash>> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path.as_ref())
        .args(["stash", "list", "-z", "--format=%H%x00%gd%x00%gs"])
        .env("GIT_TERMINAL_PROMPT", "0");
    let bytes = output(&mut command, "stash list")?;
    if bytes.is_empty() { return Ok(Vec::new()); }
    let text = std::str::from_utf8(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let text = text.strip_suffix('\0').ok_or_else(invalid)?;
    let mut fields = text.split('\0').peekable();
    let mut stashes = Vec::new();
    while fields.peek().is_some() {
        let id = fields.next().filter(|value| !value.is_empty()).ok_or_else(invalid)?.to_owned();
        let selector = fields.next().filter(|value| !value.is_empty()).ok_or_else(invalid)?.to_owned();
        let message = fields.next().ok_or_else(invalid)?.to_owned();
        stashes.push(Stash { id, selector, message });
    }
    Ok(stashes)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Git stash metadata")
}
