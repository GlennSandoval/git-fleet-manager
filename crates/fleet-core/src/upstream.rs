use std::io;
use std::path::Path;
use std::process::Command;

use crate::git::output;

/// The current branch's upstream and its commit divergence from HEAD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    /// Full upstream ref name, such as `refs/remotes/origin/main`.
    pub reference: String,
    /// Commits reachable from HEAD but not the upstream.
    pub ahead: usize,
    /// Commits reachable from the upstream but not HEAD.
    pub behind: usize,
}

/// Query the current branch's upstream and divergence.
///
/// Returns `None` for a detached HEAD, an unborn branch, or a branch without
/// an upstream. If a configured upstream cannot be resolved, returns an error
/// rather than treating it as absent. The Git queries are not atomic.
pub fn upstream(path: impl AsRef<Path>) -> io::Result<Option<Upstream>> {
    let path = path.as_ref();
    let mut refs = Command::new("git");
    refs.arg("-C").arg(path).args(["for-each-ref", "--format=%(HEAD)%00%(upstream)", "refs/heads/"])
        .env("GIT_TERMINAL_PROMPT", "0");
    let refs = output(&mut refs, "for-each-ref")?;
    let current = refs.split(|byte| *byte == b'\n').find_map(|line| line.strip_prefix(b"*\0"));
    let Some(reference) = current.filter(|reference| !reference.is_empty()) else { return Ok(None); };
    let reference = String::from_utf8(reference.to_vec()).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut counts = Command::new("git");
    counts.arg("-C").arg(path).args(["rev-list", "--left-right", "--count", "HEAD...@{upstream}"])
        .env("GIT_TERMINAL_PROMPT", "0");
    let counts = output(&mut counts, "rev-list")?;
    let counts = std::str::from_utf8(&counts).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut parts = counts.split_whitespace();
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid Git divergence counts");
    let ahead = parts.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    let behind = parts.next().ok_or_else(invalid)?.parse().map_err(|_| invalid())?;
    if parts.next().is_some() { return Err(invalid()); }
    Ok(Some(Upstream { reference, ahead, behind }))
}
