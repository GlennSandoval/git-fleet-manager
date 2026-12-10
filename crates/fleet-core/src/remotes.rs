use std::io;
use std::path::Path;
use std::process::Command;

use crate::git::output;

/// A configured remote and its effective fetch URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    /// Git's first fetch URL, after `insteadOf` rewriting. It may contain credentials.
    pub fetch_url: String,
}

/// List configured remotes and their effective fetch URLs without network access.
///
/// Returns an empty list when no remotes exist. If any URL cannot be read, or
/// the output is invalid or not UTF-8, returns an error rather than a partial list.
pub fn remotes(path: impl AsRef<Path>) -> io::Result<Vec<Remote>> {
    let path = path.as_ref();
    let mut command = Command::new("git");
    command.arg("-C").arg(path).arg("remote").env("GIT_TERMINAL_PROMPT", "0");
    let names = output(&mut command, "remote")?;
    let names = std::str::from_utf8(&names).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if !names.is_empty() && !names.ends_with('\n') { return Err(invalid()); }
    names.lines().map(|name| {
        if name.is_empty() { return Err(invalid()); }
        let mut command = Command::new("git");
        command.arg("-C").arg(path).args(["remote", "get-url", name]).env("GIT_TERMINAL_PROMPT", "0");
        let url = output(&mut command, "remote get-url")?;
        let url = std::str::from_utf8(&url).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let url = url.strip_suffix('\n').filter(|url| !url.is_empty() && !url.contains('\n')).ok_or_else(invalid)?;
        Ok(Remote { name: name.to_owned(), fetch_url: url.to_owned() })
    }).collect()
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Git remote data")
}
