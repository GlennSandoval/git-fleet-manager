//! Discovery and inspection across independently configured roots.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::time::SystemTime;

use crate::{discover_with_options, inspect_repositories, DiscoveryError, DiscoveryOptions, Repository};

/// A discovery root and the policy applied to it.
#[derive(Debug, Clone)]
pub struct RootConfig {
    /// A non-empty identifier, unique within the scan.
    pub id: String,
    /// The root directory. Returned configurations contain canonical paths.
    pub path: PathBuf,
    /// Discovery policy for this root.
    pub options: DiscoveryOptions,
}

/// A repository's identity within a configured root.
///
/// The pair of root ID and relative path identifies the repository. A root
/// that is itself a repository has an empty relative path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepositoryId {
    /// Identifier of the root containing the repository.
    pub root_id: String,
    /// Repository path relative to the canonical root.
    pub relative_path: PathBuf,
}

/// A repository summary paired with its root-relative identity.
#[derive(Debug)]
pub struct IdentifiedRepository {
    /// Identity of the discovered repository.
    pub id: RepositoryId,
    /// Independently queried repository fields, including any query failures.
    pub repository: Repository,
}

/// A discovery failure attributed to its configured root.
#[derive(Debug)]
pub struct RootDiscoveryError {
    /// Identifier of the root whose discovery encountered the error.
    pub root_id: String,
    /// The affected path and the underlying error.
    pub error: DiscoveryError,
}

/// Results of scanning multiple roots.
///
/// Discovery errors or failed repository fields indicate incomplete results;
/// they must not be interpreted as evidence that a repository is absent.
#[derive(Debug)]
pub struct MultiRootFleet {
    /// Validated configurations, ordered by ID, with canonical paths.
    pub roots: Vec<RootConfig>,
    /// Discovered summaries, ordered by root ID and relative path.
    pub repositories: Vec<IdentifiedRepository>,
    /// Discovery failures, ordered by root ID and affected path.
    pub errors: Vec<RootDiscoveryError>,
    /// Wall-clock time immediately before discovery, after root validation.
    pub started_at: SystemTime,
    /// Wall-clock time after discovery and repository inspection complete.
    /// The system clock can change during a scan.
    pub finished_at: SystemTime,
}

/// Discover and inspect repositories across multiple roots.
///
/// All IDs must be non-empty and unique, and all roots must resolve to
/// directories with no two canonical paths equal or nested. Invalid
/// configurations return an error before discovery begins. Discovery runs
/// sequentially; repository inspection shares one global worker limit. A root
/// that becomes inaccessible after validation is reported as a discovery error,
/// alongside failures encountered below other roots. Repository field failures
/// remain in their summaries. Separate Git operations are not an atomic snapshot.
pub fn scan_roots(roots: &[RootConfig], max_workers: NonZeroUsize) -> io::Result<MultiRootFleet> {
    if roots.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "at least one root is required"));
    }
    let mut ids = HashSet::with_capacity(roots.len());
    let mut canonical_roots = Vec::with_capacity(roots.len());
    for root in roots {
        if root.id.is_empty() || !ids.insert(&root.id) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "root IDs must be non-empty and unique"));
        }
        let path = fs::canonicalize(&root.path)?;
        if !fs::metadata(&path)?.is_dir() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "root is not a directory"));
        }
        if canonical_roots.iter().any(|other: &RootConfig| path.starts_with(&other.path) || other.path.starts_with(&path)) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "root directories overlap"));
        }
        canonical_roots.push(RootConfig { id: root.id.clone(), path, options: root.options.clone() });
    }
    canonical_roots.sort_unstable_by(|a, b| a.id.cmp(&b.id));

    let started_at = SystemTime::now();
    let mut paths = Vec::new();
    let mut identities = Vec::new();
    let mut errors = Vec::new();
    for root in &canonical_roots {
        match discover_with_options(&root.path, &root.options) {
            Ok(discovery) => {
                for path in discovery.repositories {
                    match path.strip_prefix(&root.path) {
                        Ok(relative_path) => {
                            identities.push(RepositoryId { root_id: root.id.clone(), relative_path: relative_path.to_path_buf() });
                            paths.push(path);
                        }
                        Err(_) => errors.push(RootDiscoveryError {
                            root_id: root.id.clone(),
                            error: DiscoveryError { path, error: io::Error::new(io::ErrorKind::InvalidData, "discovered repository is outside its root") },
                        }),
                    }
                }
                errors.extend(discovery.errors.into_iter().map(|error| RootDiscoveryError { root_id: root.id.clone(), error }));
            }
            Err(error) => errors.push(RootDiscoveryError {
                root_id: root.id.clone(),
                error: DiscoveryError { path: root.path.clone(), error },
            }),
        }
    }
    errors.sort_by(|a, b| a.root_id.cmp(&b.root_id).then_with(|| a.error.path.cmp(&b.error.path)));
    let repositories = identities.into_iter().zip(inspect_repositories(paths, max_workers).repositories)
        .map(|(id, repository)| IdentifiedRepository { id, repository })
        .collect();
    let finished_at = SystemTime::now();
    Ok(MultiRootFleet { roots: canonical_roots, repositories, errors, started_at, finished_at })
}
