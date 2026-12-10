use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::git::{output, path_from_bytes};

/// A working tree registered with a Git repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// Full HEAD object ID, or `None` for a bare repository. An unborn HEAD
    /// is reported by Git as an all-zero object ID.
    pub head: Option<String>,
    /// Full branch ref, if HEAD is attached to a branch.
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
}

/// List registered worktrees, including the main worktree or bare repository.
///
/// Paths are those reported by Git, including worktrees outside `path`. Git
/// failures and invalid or non-UTF-8 ref metadata return an error. The result
/// does not include Git's lock or prune details.
pub fn worktrees(path: impl AsRef<Path>) -> io::Result<Vec<Worktree>> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path.as_ref()).args(["worktree", "list", "--porcelain", "-z"])
        .env("GIT_TERMINAL_PROMPT", "0");
    let bytes = output(&mut command, "worktree list")?;
    if !bytes.ends_with(b"\0\0") { return Err(invalid()); }
    let mut result = Vec::new();
    let mut current: Option<Worktree> = None;
    for field in bytes.split(|byte| *byte == 0) {
        if field.is_empty() {
            if let Some(worktree) = current.take() { result.push(worktree); }
        } else if let Some(path) = field.strip_prefix(b"worktree ") {
            if current.is_some() || path.is_empty() { return Err(invalid()); }
            current = Some(Worktree { path: path_from_bytes(path)?, head: None, branch: None, detached: false, bare: false });
        } else {
            let worktree = current.as_mut().ok_or_else(invalid)?;
            if let Some(head) = field.strip_prefix(b"HEAD ") {
                worktree.head = Some(text(head)?);
            } else if let Some(branch) = field.strip_prefix(b"branch ") {
                worktree.branch = Some(text(branch)?);
            } else if field == b"detached" {
                worktree.detached = true;
            } else if field == b"bare" {
                worktree.bare = true;
            }
        }
    }
    if result.is_empty() { return Err(invalid()); }
    Ok(result)
}

fn text(bytes: &[u8]) -> io::Result<String> {
    if bytes.is_empty() { return Err(invalid()); }
    String::from_utf8(bytes.to_vec()).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Git worktree data")
}
