use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Repository-relative paths with changes in the index or working tree.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub staged: Vec<PathBuf>,
    pub unstaged: Vec<PathBuf>,
    pub untracked: Vec<PathBuf>,
}

/// Query the complete working-tree status without modifying the index.
///
/// Paths are relative to the repository root, even when `path` is a
/// subdirectory. Renames are represented by their destination. Git must be
/// available on PATH; failed or incomplete queries return an error.
pub fn status(path: impl AsRef<Path>) -> io::Result<Status> {
    let mut child = Command::new("git")
        .arg("-C").arg(path.as_ref())
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=all"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.take(64 * 1024).read_to_end(&mut bytes).map(|_| bytes)
    });
    let mut output = Vec::new();
    let read = child.stdout.take().unwrap().take(16 * 1024 * 1024 + 1).read_to_end(&mut output);
    if read.is_err() || output.len() > 16 * 1024 * 1024 { let _ = child.kill(); }
    let exit = child.wait()?;
    let stderr = reader.join().map_err(|_| io::Error::other("Git stderr reader failed"))??;
    read?;
    if output.len() > 16 * 1024 * 1024 { return Err(io::Error::other("Git status output exceeds the size limit")); }
    if !exit.success() {
        return Err(io::Error::other(format!("git status failed ({exit}): {}", String::from_utf8_lossy(&stderr).trim())));
    }
    parse(&output)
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

fn path_from_bytes(bytes: &[u8]) -> io::Result<PathBuf> {
    #[cfg(unix)]
    { use std::os::unix::ffi::OsStringExt; Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec()))) }
    #[cfg(not(unix))]
    { String::from_utf8(bytes.to_vec()).map(PathBuf::from).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)) }
}
