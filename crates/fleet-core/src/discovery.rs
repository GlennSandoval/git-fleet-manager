use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};

/// Repositories found beneath a root and errors that make the result incomplete.
#[derive(Debug)]
pub struct Discovery {
    /// Candidate working-tree paths, in deterministic order.
    pub repositories: Vec<PathBuf>,
    /// Paths that could not be inspected or traversed.
    pub errors: Vec<DiscoveryError>,
}

/// An inspection failure affecting a path and potentially its descendants.
#[derive(Debug)]
pub struct DiscoveryError {
    /// Absolute path of the affected entry, or its parent if it could not be named.
    pub path: PathBuf,
    /// The underlying filesystem error.
    pub error: io::Error,
}

/// Controls recursive discovery and browsing beneath a root.
#[derive(Debug, Clone, Default)]
pub struct DiscoveryOptions {
    /// Maximum directory depth below the root; zero checks only the root.
    pub max_depth: usize,
    /// Exact native directory names to skip, in addition to hidden names.
    pub exclude_dirs: Vec<OsString>,
}

/// The policy classification of a direct child returned by [`browse_directory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseEntryKind {
    /// A directory that can be browsed further, subject to the depth limit.
    Directory,
    /// A candidate working tree, whose descendants are outside discovery scope.
    Repository,
    /// A hidden or configured name, symlink, or filesystem boundary.
    Excluded,
    /// An entry that could not be inspected.
    Inaccessible,
}

/// A root-relative child and its discovery classification.
#[derive(Debug)]
pub struct BrowseEntry {
    /// Native path relative to the canonicalised root.
    pub path: PathBuf,
    /// Classification according to the discovery policy.
    pub kind: BrowseEntryKind,
    /// The filesystem error for an inaccessible entry, otherwise `None`.
    pub error: Option<io::Error>,
}

/// Discover candidate working trees beneath `root` through `max_depth`.
///
/// The root is depth zero. Candidates are not traversed. An invalid root or an
/// unsupported filesystem-boundary check fails the call; errors below the root
/// are included in the result and make it incomplete.
pub fn discover(root: impl AsRef<Path>, max_depth: usize) -> io::Result<Discovery> {
    discover_with_options(root, &DiscoveryOptions { max_depth, ..DiscoveryOptions::default() })
}

/// Discover candidate working trees using exact-name exclusions.
///
/// The root is always checked. Hidden directories, excluded names, symlinks and
/// filesystem boundaries are not traversed. Broken links and other inspection
/// failures are reported; a `.git` file or directory marks a candidate.
pub fn discover_with_options(root: impl AsRef<Path>, options: &DiscoveryOptions) -> io::Result<Discovery> {
    let (root, device) = prepare_root(root.as_ref())?;
    let mut result = Discovery { repositories: Vec::new(), errors: Vec::new() };
    match is_repository(&root) {
        Ok(true) => result.repositories.push(root),
        Ok(false) => walk(&root, 0, options, device, &mut result),
        Err(error) => result.errors.push(DiscoveryError { path: root, error }),
    }
    result.repositories.sort();
    result.errors.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(result)
}

/// List direct child directories and excluded or inaccessible entries.
///
/// Paths in the result are relative to `root` and sorted. An empty relative
/// path selects the root. Absolute paths, parent components, paths beyond the
/// depth limit, and paths through a candidate or excluded entry are rejected.
/// At the depth limit, the result is empty. Inaccessible children carry their
/// errors; failures to access the selected directory fail the call. On
/// platforms without boundary enforcement the call returns `Unsupported`.
pub fn browse_directory(root: impl AsRef<Path>, relative_path: impl AsRef<Path>, options: &DiscoveryOptions) -> io::Result<Vec<BrowseEntry>> {
    let (root, device) = prepare_root(root.as_ref())?;
    let mut path = root.clone();
    let mut relative = PathBuf::new();
    let mut depth = 0;
    for component in relative_path.as_ref().components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(name) => {
                if depth >= options.max_depth {
                    return Err(invalid_path("path exceeds maximum depth"));
                }
                if is_repository(&path)? {
                    return Err(invalid_path("cannot browse through a repository"));
                }
                path.push(name);
                relative.push(name);
                match classify(&path, name, options, device) {
                    Classification::Directory => {},
                    Classification::Inaccessible(error) => return Err(error),
                    _ => return Err(invalid_path("path is outside discovery scope")),
                }
                depth += 1;
            }
            _ => return Err(invalid_path("path must be relative and contain no parent components")),
        }
    }
    if is_repository(&path)? || depth == options.max_depth {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(&path)? {
        let entry = entry?;
        let name = entry.file_name();
        let child = entry.path();
        let classification = classify(&child, &name, options, device);
        let (kind, error) = match classification {
            Classification::Directory => match fs::read_dir(&child) {
                Ok(_) => (BrowseEntryKind::Directory, None),
                Err(error) => (BrowseEntryKind::Inaccessible, Some(error)),
            },
            Classification::Repository => (BrowseEntryKind::Repository, None),
            Classification::Excluded => (BrowseEntryKind::Excluded, None),
            Classification::Inaccessible(error) => (BrowseEntryKind::Inaccessible, Some(error)),
            Classification::Other => continue,
        };
        entries.push(BrowseEntry { path: relative.join(name), kind, error });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

fn invalid_path(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(unix)]
type Device = u64;
#[cfg(not(unix))]
type Device = ();

#[cfg(unix)]
fn device(metadata: &Metadata) -> io::Result<Device> {
    use std::os::unix::fs::MetadataExt;
    Ok(metadata.dev())
}

#[cfg(not(unix))]
fn device(_: &Metadata) -> io::Result<Device> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "filesystem boundary checks are unsupported on this platform"))
}

fn prepare_root(root: &Path) -> io::Result<(PathBuf, Device)> {
    let root = fs::canonicalize(root)?;
    let metadata = fs::metadata(&root)?;
    if !metadata.is_dir() {
        return Err(invalid_path("root is not a directory"));
    }
    Ok((root, device(&metadata)?))
}

fn is_repository(path: &Path) -> io::Result<bool> {
    let marker = path.join(".git");
    match fs::symlink_metadata(&marker) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            let target = fs::metadata(marker)?;
            Ok(target.is_dir() || target.is_file())
        }
        Ok(metadata) => Ok(metadata.is_dir() || metadata.is_file()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

enum Classification {
    Directory,
    Repository,
    Excluded,
    Inaccessible(io::Error),
    Other,
}

fn classify(path: &Path, name: &OsStr, options: &DiscoveryOptions, root_device: Device) -> Classification {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => return Classification::Inaccessible(error),
    };
    if metadata.file_type().is_symlink() {
        if name.to_string_lossy().starts_with('.') || options.exclude_dirs.iter().any(|excluded| excluded == name) {
            return Classification::Excluded;
        }
        return match fs::metadata(path) {
            Ok(_) => Classification::Excluded,
            Err(error) => Classification::Inaccessible(error),
        };
    }
    if !metadata.is_dir() {
        return Classification::Other;
    }
    if name.to_string_lossy().starts_with('.') || options.exclude_dirs.iter().any(|excluded| excluded == name) {
        return Classification::Excluded;
    }
    match device(&metadata) {
        Ok(child_device) if child_device != root_device => return Classification::Excluded,
        Err(error) => return Classification::Inaccessible(error),
        _ => {},
    }
    match is_repository(path) {
        Ok(true) => Classification::Repository,
        Ok(false) => Classification::Directory,
        Err(error) => Classification::Inaccessible(error),
    }
}

fn walk(path: &Path, depth: usize, options: &DiscoveryOptions, root_device: Device, result: &mut Discovery) {
    if depth == options.max_depth { return; }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => { result.errors.push(DiscoveryError { path: path.to_owned(), error }); return; }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => { result.errors.push(DiscoveryError { path: path.to_owned(), error }); continue; }
        };
        let child = entry.path();
        match classify(&child, &entry.file_name(), options, root_device) {
            Classification::Directory => walk(&child, depth + 1, options, root_device, result),
            Classification::Repository => result.repositories.push(child),
            Classification::Inaccessible(error) => result.errors.push(DiscoveryError { path: child, error }),
            Classification::Excluded | Classification::Other => {},
        }
    }
}
