use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::git::{output, path_from_bytes};

/// Repository-relative paths with changes in the index or working tree.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub staged: Vec<PathBuf>,
    pub unstaged: Vec<PathBuf>,
    pub untracked: Vec<PathBuf>,
}

impl Status {
    /// Whether the index and working tree have no reported changes.
    ///
    /// Untracked files make the status dirty; ignored files do not.
    pub fn is_clean(&self) -> bool {
        self.staged.is_empty() && self.unstaged.is_empty() && self.untracked.is_empty()
    }
}

/// Query the complete working-tree status without modifying the index.
///
/// Paths are relative to the repository root, even when `path` is a
/// subdirectory. Renames are represented by their destination. Git must be
/// available on PATH; failed or incomplete queries return an error.
pub fn status(path: impl AsRef<Path>) -> io::Result<Status> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path.as_ref())
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=all"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    parse(&output(&mut command, "status")?)
}

fn parse(raw: &[u8]) -> io::Result<Status> {
    let mut result = Status::default();
    let mut records = raw.split(|byte| *byte == 0);
    while let Some(record) = records.next() {
        if record.is_empty() { continue; }
        if record.len() < 4 || record[2] != b' ' { return Err(io::Error::other("invalid Git status record")); }
        let path = path_from_bytes(&record[3..])?;
        if &record[..2] == b"??" { result.untracked.push(path); continue; }
        if record[..2].iter().any(|c| *c == b'R' || *c == b'C') && records.next().is_none_or(|source| source.is_empty()) {
            return Err(io::Error::other("invalid Git rename record"));
        }
        if record[0] != b' ' { result.staged.push(path.clone()); }
        if record[1] != b' ' { result.unstaged.push(path); }
    }
    Ok(result)
}

