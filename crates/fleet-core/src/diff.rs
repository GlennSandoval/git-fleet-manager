use std::io;
use std::path::Path;
use std::process::Command;

use crate::git::output;

/// The changes to compare when reading a repository diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    /// Compare the index with HEAD, or the empty tree for an unborn HEAD.
    Staged,
    /// Compare the working tree with the index.
    Unstaged,
}

/// Read a repository-wide Git patch for staged or unstaged tracked changes.
///
/// Untracked files are not included. The patch is returned as bytes because
/// paths and file content need not be UTF-8. External diff and text-conversion
/// commands are disabled. Binary files may be represented by a summary rather
/// than a patch. Failed or oversized queries return an error.
pub fn diff(path: impl AsRef<Path>, kind: DiffKind) -> io::Result<Vec<u8>> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path.as_ref())
        .args(["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-relative"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    if kind == DiffKind::Staged { command.arg("--cached"); }
    output(&mut command, "diff")
}
