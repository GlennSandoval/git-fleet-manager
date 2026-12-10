use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::git::{output, path_from_bytes};

/// List tracked index paths relative to the repository root.
///
/// The entire index is queried even if `path` is a subdirectory. Paths staged
/// for deletion are absent; files deleted only from the working tree remain.
/// Git must be on PATH. Failed or oversized queries return an error.
pub fn tracked_paths(path: impl AsRef<Path>) -> io::Result<Vec<PathBuf>> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path.as_ref())
        .args(["ls-files", "--full-name", "-z", "--", ":/"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .env_remove("GIT_NOGLOB_PATHSPECS");
    let bytes = output(&mut command, "ls-files")?;
    if !bytes.is_empty() && !bytes.ends_with(&[0]) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "incomplete Git path list"));
    }
    bytes.split(|byte| *byte == 0).filter(|part| !part.is_empty()).map(path_from_bytes).collect()
}
