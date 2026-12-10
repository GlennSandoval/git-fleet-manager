use std::io;
use std::path::Path;
use std::process::Command;

use crate::git::output;

/// A local branch and the commit it references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// Branch name relative to `refs/heads/`.
    pub name: String,
    /// Full object ID of the branch tip.
    pub tip: String,
    /// Committer timestamp of the tip, in seconds since the Unix epoch.
    pub last_commit_time: i64,
    /// Whether this branch is checked out in the queried worktree.
    pub is_current: bool,
}

/// List existing local branches in Git's refname order.
///
/// An unborn branch has no ref and is not listed. Detached HEAD has no current
/// branch. Git failures, invalid output and non-UTF-8 names are returned as errors.
pub fn branches(path: impl AsRef<Path>) -> io::Result<Vec<Branch>> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path.as_ref()).args([
        "for-each-ref", "--sort=refname", "--format=%(refname)%00%(objectname)%00%(HEAD)%00%(committerdate:unix)", "refs/heads/",
    ]).env("GIT_TERMINAL_PROMPT", "0");
    let bytes = output(&mut command, "for-each-ref")?;
    if !bytes.is_empty() && !bytes.ends_with(b"\n") { return Err(invalid()); }
    let text = std::str::from_utf8(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    text.lines().map(|line| {
        let mut fields = line.split('\0');
        let name = fields.next().and_then(|name| name.strip_prefix("refs/heads/"))
            .filter(|name| !name.is_empty()).ok_or_else(invalid)?;
        let tip = fields.next().filter(|tip| !tip.is_empty()).ok_or_else(invalid)?;
        let is_current = match fields.next() {
            Some("*") => true,
            Some(" ") => false,
            _ => return Err(invalid()),
        };
        let last_commit_time = fields.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
        if fields.next().is_some() { return Err(invalid()); }
        Ok(Branch { name: name.to_owned(), tip: tip.to_owned(), is_current, last_commit_time })
    }).collect()
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Git branch data")
}
