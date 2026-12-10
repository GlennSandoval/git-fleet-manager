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
    run_diff(path.as_ref(), kind, None)
}

/// Read a staged or unstaged patch for one repository-relative path.
///
/// The path is treated literally, including Git pathspec metacharacters. A
/// directory selects its descendants. Absolute paths, parent traversal, and
/// empty paths are rejected. Other diff behaviour is the same as [`diff`].
pub fn diff_path(path: impl AsRef<Path>, kind: DiffKind, relative_path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    let relative_path = relative_path.as_ref();
    if relative_path.as_os_str().is_empty()
        || !relative_path.components().all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "diff path must be a nonempty repository-relative path"));
    }
    run_diff(path.as_ref(), kind, Some(relative_path))
}

fn run_diff(path: &Path, kind: DiffKind, relative_path: Option<&Path>) -> io::Result<Vec<u8>> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path)
        .args(["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-relative"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    if kind == DiffKind::Staged { command.arg("--cached"); }
    if let Some(relative_path) = relative_path {
        let mut pathspec = std::ffi::OsString::from(":(top,literal)");
        pathspec.push(relative_path);
        command.arg("--").arg(pathspec)
            .env_remove("GIT_LITERAL_PATHSPECS")
            .env_remove("GIT_GLOB_PATHSPECS")
            .env_remove("GIT_NOGLOB_PATHSPECS")
            .env_remove("GIT_ICASE_PATHSPECS");
    }
    output(&mut command, "diff")
}
