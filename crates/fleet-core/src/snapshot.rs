use std::ffi::OsStr;
use std::fmt;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use crate::git::path_from_bytes;

/// An immutable view of a repository at a resolved commit.
#[derive(Debug, Clone)]
pub struct Snapshot {
    repo: PathBuf,
    commit_id: String,
}

/// A failure to resolve or inspect a snapshot.
#[derive(Debug)]
pub enum SnapshotError {
    /// The revision does not resolve to a commit or is not a valid revision argument.
    InvalidRevision,
    /// The path is not a valid repository-relative path for the operation.
    InvalidPath,
    /// The requested path does not exist in the snapshot.
    NotFound,
    /// The requested operation cannot be performed on this type of entry.
    UnsupportedType,
    /// The requested content or tree listing exceeds its size limit.
    TooLarge,
    /// Git could not be run or returned an unexpected failure or malformed output.
    Git(io::Error),
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRevision => f.write_str("invalid revision"),
            Self::InvalidPath => f.write_str("invalid repository-relative path"),
            Self::NotFound => f.write_str("snapshot path not found"),
            Self::UnsupportedType => f.write_str("unsupported snapshot entry type"),
            Self::TooLarge => f.write_str("snapshot output exceeds size limit"),
            Self::Git(error) => write!(f, "Git error: {error}"),
        }
    }
}

impl std::error::Error for SnapshotError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self { Self::Git(error) => Some(error), _ => None }
    }
}

impl From<io::Error> for SnapshotError {
    fn from(error: io::Error) -> Self { Self::Git(error) }
}

/// A direct child of a tree, with a repository-relative native path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    /// Repository-relative path of this entry.
    pub path: PathBuf,
    /// Git entry type, including links and submodules without following them.
    pub kind: TreeEntryKind,
    /// Full Git object ID of the entry.
    pub object_id: String,
}

/// Types of entries stored in a Git tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeEntryKind {
    /// A directory tree.
    Tree,
    /// A regular file blob.
    Blob,
    /// A symbolic link, which is never followed.
    Symlink,
    /// A submodule, which is never traversed.
    Submodule,
}

impl Snapshot {
    /// Resolve `revision` to a full commit ID and pin subsequent reads to it.
    ///
    /// Revision expressions accepted by Git may be used, but option-like and
    /// empty arguments are rejected. Git and the repository must remain available.
    pub fn resolve(repo: impl AsRef<Path>, revision: &str) -> Result<Self, SnapshotError> {
        if revision.is_empty() || revision.starts_with('-') || revision.contains('\0') {
            return Err(SnapshotError::InvalidRevision);
        }
        let repo = if repo.as_ref().is_absolute() {
            repo.as_ref().to_path_buf()
        } else {
            std::env::current_dir()?.join(repo)
        };
        let mut cmd = git(&repo);
        cmd.args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
            .arg(format!("{revision}^{{commit}}"));
        let (status, bytes, stderr) = run(&mut cmd, 1024)?;
        if !status.success() {
            if status.code() == Some(1) { return Err(SnapshotError::InvalidRevision); }
            return Err(git_failure(status, &stderr));
        }
        let commit_id = parse_oid_line(&bytes)?.to_owned();
        Ok(Self { repo, commit_id })
    }

    /// Return the full object ID of the pinned commit.
    pub fn commit_id(&self) -> &str { &self.commit_id }

    /// List direct children of a tree in Git order.
    ///
    /// An empty path selects the repository root. Other paths must consist
    /// solely of normal repository-relative components. Links and submodules
    /// are returned as entries but cannot be traversed. Listings exceeding
    /// 16 MiB of Git output return [`SnapshotError::TooLarge`].
    pub fn list_tree(&self, path: impl AsRef<Path>) -> Result<Vec<TreeEntry>, SnapshotError> {
        let path = path.as_ref();
        validate_path(path, true)?;
        let oid = if path.as_os_str().is_empty() {
            self.commit_id.clone()
        } else {
            let entry = self.lookup(path)?;
            if entry.kind != TreeEntryKind::Tree { return Err(SnapshotError::UnsupportedType); }
            entry.object_id
        };
        self.entries(&oid, path)
    }

    /// Read a regular file's bytes without following links or submodules.
    ///
    /// The nonempty path must consist solely of normal repository-relative
    /// components. Files larger than `max_bytes` return [`SnapshotError::TooLarge`]
    /// without reading their contents. Binary content is returned unchanged.
    pub fn read_file(&self, path: impl AsRef<Path>, max_bytes: usize) -> Result<Vec<u8>, SnapshotError> {
        let path = path.as_ref();
        validate_path(path, false)?;
        let entry = self.lookup(path)?;
        if entry.kind != TreeEntryKind::Blob { return Err(SnapshotError::UnsupportedType); }
        let mut size_cmd = git(&self.repo);
        size_cmd.args(["cat-file", "-s", &entry.object_id]);
        let size_bytes = checked(&mut size_cmd, 128)?;
        let size = std::str::from_utf8(&size_bytes).map_err(invalid_data)?
            .trim_end_matches('\n').parse::<u64>().map_err(invalid_data)?;
        if size > max_bytes as u64 { return Err(SnapshotError::TooLarge); }
        let mut content_cmd = git(&self.repo);
        content_cmd.args(["cat-file", "blob", &entry.object_id]);
        let content = checked(&mut content_cmd, size as usize)?;
        if content.len() as u64 != size { return Err(malformed()); }
        Ok(content)
    }

    fn lookup(&self, path: &Path) -> Result<TreeEntry, SnapshotError> {
        let mut oid = self.commit_id.clone();
        let mut parent = PathBuf::new();
        let mut components = path.components().peekable();
        while let Some(Component::Normal(name)) = components.next() {
            let entry = self.entries(&oid, &parent)?.into_iter()
                .find(|entry| entry.path.file_name() == Some(name))
                .ok_or(SnapshotError::NotFound)?;
            if components.peek().is_none() { return Ok(entry); }
            if entry.kind != TreeEntryKind::Tree { return Err(SnapshotError::UnsupportedType); }
            oid = entry.object_id;
            parent.push(name);
        }
        Err(SnapshotError::InvalidPath)
    }

    fn entries(&self, oid: &str, parent: &Path) -> Result<Vec<TreeEntry>, SnapshotError> {
        let mut cmd = git(&self.repo);
        cmd.args(["ls-tree", "-z", oid]);
        let bytes = checked(&mut cmd, 16 * 1024 * 1024)?;
        if !bytes.is_empty() && !bytes.ends_with(&[0]) { return Err(malformed()); }
        let mut entries = Vec::new();
        for record in bytes.strip_suffix(&[0]).unwrap_or(&[]).split(|byte| *byte == 0).filter(|record| !record.is_empty()) {
            let tab = record.iter().position(|b| *b == b'\t').ok_or_else(malformed)?;
            let mut header = record[..tab].split(|b| *b == b' ');
            let mode = header.next().ok_or_else(malformed)?;
            let kind = match (mode, header.next().ok_or_else(malformed)?) {
                (b"040000", b"tree") => TreeEntryKind::Tree,
                (b"100644" | b"100755", b"blob") => TreeEntryKind::Blob,
                (b"120000", b"blob") => TreeEntryKind::Symlink,
                (b"160000", b"commit") => TreeEntryKind::Submodule,
                _ => return Err(malformed()),
            };
            let object_id = std::str::from_utf8(header.next().ok_or_else(malformed)?).map_err(invalid_data)?;
            if header.next().is_some() || !valid_oid(object_id) { return Err(malformed()); }
            let name = path_from_bytes(&record[tab + 1..])?;
            if name.components().count() != 1 || !matches!(name.components().next(), Some(Component::Normal(_))) {
                return Err(malformed());
            }
            entries.push(TreeEntry { path: parent.join(name), kind, object_id: object_id.to_owned() });
        }
        Ok(entries)
    }
}

fn validate_path(path: &Path, root_allowed: bool) -> Result<(), SnapshotError> {
    if path.as_os_str().is_empty() {
        return if root_allowed { Ok(()) } else { Err(SnapshotError::InvalidPath) };
    }
    let mut rebuilt = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) if !contains_nul(name) => rebuilt.push(name),
            _ => return Err(SnapshotError::InvalidPath),
        }
    }
    if rebuilt.as_os_str() != path.as_os_str() { return Err(SnapshotError::InvalidPath); }
    Ok(())
}

#[cfg(unix)]
fn contains_nul(value: &OsStr) -> bool {
    use std::os::unix::ffi::OsStrExt;
    value.as_bytes().contains(&0)
}
#[cfg(windows)]
fn contains_nul(value: &OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    value.encode_wide().any(|c| c == 0)
}
#[cfg(not(any(unix, windows)))]
fn contains_nul(value: &OsStr) -> bool { value.to_string_lossy().contains('\0') }

fn git(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo).env("GIT_TERMINAL_PROMPT", "0").env("GIT_NO_REPLACE_OBJECTS", "1");
    cmd
}
fn checked(cmd: &mut Command, limit: usize) -> Result<Vec<u8>, SnapshotError> {
    let (status, bytes, stderr) = run(cmd, limit)?;
    if !status.success() { return Err(git_failure(status, &stderr)); }
    Ok(bytes)
}

fn run(cmd: &mut Command, limit: usize) -> Result<(ExitStatus, Vec<u8>, Vec<u8>), SnapshotError> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut stderr = child.stderr.take().expect("piped stderr");
    let reader = std::thread::spawn(move || {
        let mut saved = Vec::new();
        let mut buf = [0; 4096];
        loop {
            let n = stderr.read(&mut buf)?;
            if n == 0 { break; }
            let remaining = 65536usize.saturating_sub(saved.len());
            saved.extend_from_slice(&buf[..n.min(remaining)]);
        }
        Ok::<_, io::Error>(saved)
    });
    let mut bytes = Vec::new();
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut buf = [0; 8192];
    let read_result = loop {
        match stdout.read(&mut buf) {
            Ok(0) => break Ok(false),
            Ok(n) if n > limit.saturating_sub(bytes.len()) => break Ok(true),
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(error) => break Err(error),
        }
    };
    if !matches!(read_result, Ok(false)) { let _ = child.kill(); }
    drop(stdout);
    let status = child.wait()?;
    let stderr = reader.join().map_err(|_| io::Error::other("Git stderr reader failed"))??;
    if read_result? { return Err(SnapshotError::TooLarge); }
    Ok((status, bytes, stderr))
}

fn git_failure(status: ExitStatus, stderr: &[u8]) -> SnapshotError {
    SnapshotError::Git(io::Error::other(format!("Git failed ({status}): {}", String::from_utf8_lossy(stderr).trim())))
}

fn valid_oid(oid: &str) -> bool {
    (oid.len() == 40 || oid.len() == 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_oid_line(bytes: &[u8]) -> Result<&str, SnapshotError> {
    let text = std::str::from_utf8(bytes).map_err(invalid_data)?;
    let oid = text.strip_suffix('\n').ok_or_else(malformed)?;
    if !valid_oid(oid) { return Err(malformed()); }
    Ok(oid)
}

fn invalid_data(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> SnapshotError {
    SnapshotError::Git(io::Error::new(io::ErrorKind::InvalidData, error))
}

fn malformed() -> SnapshotError { invalid_data("malformed Git output") }
