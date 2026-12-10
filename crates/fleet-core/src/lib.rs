//! Core functionality for working with fleets of local Git repositories.

mod status;
pub use status::{Status, status};

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The outcome of discovering repositories beneath a root directory.
///
/// Errors identify paths that could not be inspected. A result with errors is
/// incomplete and must not be used as proof that a repository is absent.
#[derive(Debug)]
pub struct Discovery {
    pub repositories: Vec<PathBuf>,
    pub errors: Vec<DiscoveryError>,
}

/// A path that could not be inspected during discovery.
#[derive(Debug)]
pub struct DiscoveryError {
    pub path: PathBuf,
    pub error: io::Error,
}

/// Discover working trees beneath `root`, without following directory symlinks.
///
/// The root is depth zero. Once a repository is found, its children are not
/// searched. An invalid root returns an error; failures below it are reported
/// in the result so callers can distinguish incomplete discovery from success.
/// Hidden directories are skipped, as in the proof of concept.
pub fn discover(root: impl AsRef<Path>, max_depth: usize) -> io::Result<Discovery> {
    let root = fs::canonicalize(root)?;
    if !fs::metadata(&root)?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "root is not a directory"));
    }
    let mut result = Discovery { repositories: Vec::new(), errors: Vec::new() };
    walk(&root, 0, max_depth, &mut result);
    Ok(result)
}

/// A repository and its working-tree status.
#[derive(Debug)]
pub struct Repository {
    pub path: PathBuf,
    pub status: Status,
}

/// Fleet results; any errors mean the result is incomplete.
#[derive(Debug)]
pub struct Fleet {
    pub repositories: Vec<Repository>,
    pub errors: Vec<DiscoveryError>,
}

/// Discover repositories and query their working-tree status.
///
/// Per-path failures are reported alongside successful results.
pub fn scan(root: impl AsRef<Path>, max_depth: usize) -> io::Result<Fleet> {
    let discovery = discover(root, max_depth)?;
    let mut fleet = Fleet { repositories: Vec::new(), errors: discovery.errors };
    for path in discovery.repositories {
        match status(&path) {
            Ok(status) => fleet.repositories.push(Repository { path, status }),
            Err(error) => fleet.errors.push(DiscoveryError { path, error }),
        }
    }
    Ok(fleet)
}

fn walk(path: &Path, depth: usize, max_depth: usize, result: &mut Discovery) {
    match fs::metadata(path.join(".git")) {
        Ok(marker) if marker.is_dir() || marker.is_file() => {
            result.repositories.push(path.to_owned());
            return;
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            result.errors.push(DiscoveryError { path: path.to_owned(), error });
            return;
        }
        _ => {}
    }
    if depth == max_depth { return; }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => { result.errors.push(DiscoveryError { path: path.to_owned(), error }); return; }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => { result.errors.push(DiscoveryError { path: path.to_owned(), error }); continue; }
        };
        if entry.file_name().to_string_lossy().starts_with('.') { continue; }
        let child = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => walk(&child, depth + 1, max_depth, result),
            Ok(_) => {},
            Err(error) => result.errors.push(DiscoveryError { path: child, error }),
        }
    }
    result.repositories.sort();
}
