use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::git::{output, path_from_bytes};

/// Find the absolute working-tree root containing `path`.
///
/// Supports linked worktrees and directories within a working tree. Bare
/// repositories and paths outside a working tree return an error. Git must be
/// available on PATH.
pub fn repository_root(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path.as_ref())
        .args(["rev-parse", "--path-format=absolute", "--show-toplevel"])
        .env("GIT_TERMINAL_PROMPT", "0");
    let mut bytes = output(&mut command, "rev-parse")?;
    if bytes.pop() != Some(b'\n') || bytes.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid Git working-tree root"));
    }
    let root = path_from_bytes(&bytes)?;
    if !root.is_absolute() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Git returned a relative working-tree root"));
    }
    Ok(root)
}
