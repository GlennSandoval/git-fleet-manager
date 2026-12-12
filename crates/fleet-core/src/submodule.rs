use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::git::{output, path_from_bytes};

/// A direct submodule recorded in the superproject's index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submodule {
    /// Path relative to the superproject working-tree root.
    pub path: PathBuf,
    /// Name from the working-tree `.gitmodules`, if configured for this path.
    pub name: Option<String>,
    /// URL from the working-tree `.gitmodules`, if configured.
    ///
    /// This is the configured value, which can contain credentials. It is not
    /// resolved against a remote or replaced by local Git configuration.
    pub url: Option<String>,
    /// Full object ID recorded in the stage-0 index, not the checkout's HEAD.
    pub recorded_commit: String,
    /// Current state of the local checkout.
    pub checkout: SubmoduleCheckout,
}

/// State of a direct submodule's working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmoduleCheckout {
    /// The checkout directory is absent or is an empty, uninitialised directory.
    Missing,
    /// A repository rooted at the submodule path has a readable HEAD and status.
    Present {
        /// Full object ID of the checkout's HEAD.
        head: String,
        /// Whether Git reports staged, unstaged, untracked or submodule changes.
        dirty: bool,
    },
}

/// Inspect direct submodules of the repository containing `path`, read-only.
///
/// Stage-0 gitlinks in the index determine the paths and recorded commits;
/// staged additions and removals therefore affect the result independently of
/// HEAD. Unmerged gitlinks are an error. Entries in the working-tree
/// `.gitmodules` supply optional names and URLs: index-only gitlinks have no
/// metadata, and configured-only entries are omitted. Duplicate or inconsistent
/// configuration, including duplicate paths or repeated path/URL keys, is an
/// error. Git parses `.gitmodules`; its contents need not match the index or
/// HEAD. URLs are returned verbatim and may contain credentials.
///
/// Only direct submodules are listed, not their descendants. A missing or empty
/// uninitialised directory is `Missing`; an existing nonempty directory must be
/// a working tree rooted at that exact path, with a readable HEAD and status.
/// Dirty status includes untracked files and nested submodule changes, but not
/// ignored files. Git configuration and environment can affect Git's results.
/// Separate reads are not atomic, so concurrent changes can yield inconsistent
/// results or errors. This function does not initialise, update, fetch, or write
/// repositories and makes no network requests.
///
/// # Errors
///
/// Returns an error for Git failures, inaccessible files or checkouts, invalid
/// repositories or HEADs, malformed Git output, invalid text metadata, and
/// invalid or inconsistent `.gitmodules` configuration.
pub fn submodules(path: impl AsRef<Path>) -> io::Result<Vec<Submodule>> {
    let root = repository_root(path.as_ref())?;
    let mut command = git(&root);
    command.args(["ls-files", "--stage", "--full-name", "-z"]);
    let index = output(&mut command, "ls-files")?;
    let mut links = Vec::new();
    let mut paths = HashSet::new();
    for record in records(&index)? {
        let tab = record.iter().position(|b| *b == b'\t').ok_or_else(invalid)?;
        let mut fields = record[..tab].split(|b| *b == b' ');
        let mode = fields.next().ok_or_else(invalid)?;
        let oid = fields.next().ok_or_else(invalid)?;
        let stage = fields.next().ok_or_else(invalid)?;
        if fields.next().is_some() || mode.len() != 6 || !mode.iter().all(u8::is_ascii_digit)
            || !matches!(stage, b"0" | b"1" | b"2" | b"3") || record.len() == tab + 1
        { return Err(invalid()); }
        let oid = object_id(oid)?;
        if mode == b"160000" {
            if stage != b"0" { return Err(io::Error::new(io::ErrorKind::InvalidData, "unmerged submodule gitlink")); }
            let path = relative_path(&record[tab + 1..])?;
            if !paths.insert(path.clone()) { return Err(invalid()); }
            links.push((path, oid));
        }
    }
    let mut config = configuration(&root)?;
    let mut result = Vec::with_capacity(links.len());
    for (path, recorded_commit) in links {
        let metadata = config.remove(&path);
        let checkout = checkout(&root.join(&path))?;
        result.push(Submodule {
            path,
            name: metadata.as_ref().map(|(name, _)| name.clone()),
            url: metadata.and_then(|(_, url)| url),
            recorded_commit,
            checkout,
        });
    }
    Ok(result)
}

fn git(path: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(path).env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0");
    command
}

fn repository_root(path: &Path) -> io::Result<PathBuf> {
    let mut command = git(path);
    command.args(["rev-parse", "--path-format=absolute", "--show-toplevel"]);
    let bytes = output(&mut command, "rev-parse --show-toplevel")?;
    let bytes = bytes.strip_suffix(b"\n").filter(|b| !b.is_empty()).ok_or_else(invalid)?;
    path_from_bytes(bytes)
}

fn records(bytes: &[u8]) -> io::Result<impl Iterator<Item = &[u8]>> {
    if !bytes.is_empty() && (!bytes.ends_with(b"\0") || bytes[0] == 0 || bytes.windows(2).any(|w| w == b"\0\0")) {
        return Err(invalid());
    }
    Ok(bytes.split(|b| *b == 0).filter(|record| !record.is_empty()))
}

fn object_id(bytes: &[u8]) -> io::Result<String> {
    if !matches!(bytes.len(), 40 | 64) || !bytes.iter().all(u8::is_ascii_hexdigit) { return Err(invalid()); }
    String::from_utf8(bytes.to_vec()).map_err(|_| invalid())
}

fn relative_path(bytes: &[u8]) -> io::Result<PathBuf> {
    let path = path_from_bytes(bytes)?;
    if path.as_os_str().is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(invalid());
    }
    Ok(path)
}

#[derive(Default)]
struct ConfigEntry {
    path: Option<PathBuf>,
    url: Option<String>,
}

fn configuration(root: &Path) -> io::Result<HashMap<PathBuf, (String, Option<String>)>> {
    let file = root.join(".gitmodules");
    match fs::symlink_metadata(&file) {
        Ok(_) => {},
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(error),
    }
    let mut command = git(root);
    command.arg("config").arg("--null").arg("--file").arg(&file).arg("--list");
    let bytes = output(&mut command, "config --list")?;
    let mut entries: HashMap<String, ConfigEntry> = HashMap::new();
    for record in records(&bytes)? {
        let newline = record.iter().position(|b| *b == b'\n').ok_or_else(invalid)?;
        let key = &record[..newline];
        let Some(key) = key.strip_prefix(b"submodule.") else { continue };
        let (name, is_path) = if let Some(name) = key.strip_suffix(b".path") {
            (name, true)
        } else if let Some(name) = key.strip_suffix(b".url") {
            (name, false)
        } else { continue };
        if name.is_empty() { return Err(invalid()); }
        let name = std::str::from_utf8(name).map_err(|_| invalid())?.to_owned();
        let entry = entries.entry(name).or_default();
        let value = &record[newline + 1..];
        if is_path {
            if entry.path.is_some() { return Err(invalid()); }
            entry.path = Some(relative_path(value)?);
        } else {
            if entry.url.is_some() { return Err(invalid()); }
            entry.url = Some(std::str::from_utf8(value).map_err(|_| invalid())?.to_owned());
        }
    }
    let mut result = HashMap::new();
    for (name, entry) in entries {
        let path = entry.path.ok_or_else(invalid)?;
        if result.insert(path, (name, entry.url)).is_some() { return Err(invalid()); }
    }
    Ok(result)
}

fn checkout(path: &Path) -> io::Result<SubmoduleCheckout> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(SubmoduleCheckout::Missing),
        Err(error) => return Err(error),
        Ok(_) => {},
    }
    match fs::symlink_metadata(path.join(OsStr::new(".git"))) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if fs::read_dir(path)?.next().transpose()?.is_none() { return Ok(SubmoduleCheckout::Missing); }
            return Err(io::Error::new(io::ErrorKind::InvalidData, "submodule checkout is not a repository"));
        },
        Err(error) => return Err(error),
        Ok(_) => {},
    }
    let root = repository_root(path)?;
    if fs::canonicalize(&root)? != fs::canonicalize(path)? {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "submodule checkout is not rooted at its path"));
    }
    let mut command = git(path);
    command.args(["rev-parse", "--verify", "HEAD^{commit}"]);
    let bytes = output(&mut command, "rev-parse HEAD")?;
    let head = object_id(bytes.strip_suffix(b"\n").ok_or_else(invalid)?)?;
    let mut command = git(path);
    command.args(["status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignore-submodules=none"]);
    let bytes = output(&mut command, "status")?;
    let mut status = records(&bytes)?;
    let mut dirty = false;
    while let Some(record) = status.next() {
        if record.len() < 4 || record[2] != b' ' || record[3..].is_empty()
            || !record[..2].iter().all(|c| b" MTADRCU?!".contains(c)) {
            return Err(invalid());
        }
        dirty = true;
        if record[..2].iter().any(|c| *c == b'R' || *c == b'C')
            && status.next().is_none() {
            return Err(invalid());
        }
    }
    Ok(SubmoduleCheckout::Present { head, dirty })
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Git submodule data")
}
