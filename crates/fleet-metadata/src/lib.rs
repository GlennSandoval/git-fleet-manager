//! Persistent, root-relative repository metadata and conservative discovery state.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

use fleet_core::{DiscoveryOptions, MultiRootFleet, RepositoryId, RootConfig};
use rusqlite::{params, Connection, OptionalExtension, Result};

/// User-controlled fields, independent of discovery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepositoryMetadata {
    /// Optional display label.
    pub display_name: Option<String>,
    /// Whether the repository is pinned.
    pub pinned: bool,
    /// Whether the repository is archived.
    pub archived: bool,
    /// Free-form notes.
    pub notes: String,
}

/// State established by the latest reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryState {
    /// A candidate was discovered, regardless of inspection errors.
    Active,
    /// An equivalent, complete discovery established the candidate is absent.
    Missing,
    /// Discovery cannot establish whether the candidate is present.
    Unknown,
}

/// A repository identity, its user metadata, and its discovery state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryRecord {
    pub id: RepositoryId,
    pub metadata: RepositoryMetadata,
    pub state: RepositoryState,
}

/// SQLite-backed repository metadata.
pub struct MetadataStore {
    connection: Connection,
}

impl MetadataStore {
    /// Open or create a database and initialize its schema.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let connection = Connection::open(path)?;
        connection.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS repositories (
                 root_id TEXT NOT NULL,
                 path BLOB NOT NULL,
                 display_name TEXT,
                 pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
                 archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
                 notes TEXT NOT NULL DEFAULT '',
                 state INTEGER NOT NULL CHECK (state IN (0, 1, 2)),
                 PRIMARY KEY (root_id, path)
             );
             CREATE TABLE IF NOT EXISTS root_scopes (
                 root_id TEXT PRIMARY KEY NOT NULL,
                 scope BLOB NOT NULL
             );
             COMMIT;",
        )?;
        Ok(Self { connection })
    }

    /// Retrieve a record by its validated root-relative identity.
    pub fn get(&self, id: &RepositoryId) -> Result<Option<RepositoryRecord>> {
        validate_id(id)?;
        self.connection.query_row(
            "SELECT root_id, path, display_name, pinned, archived, notes, state FROM repositories WHERE root_id = ?1 AND path = ?2",
            params![id.root_id, native_bytes(id.relative_path.as_os_str())],
            read_record,
        ).optional()
    }

    /// List all records ordered by their stored identity.
    pub fn list(&self) -> Result<Vec<RepositoryRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT root_id, path, display_name, pinned, archived, notes, state FROM repositories ORDER BY root_id, path",
        )?;
        statement.query_map([], read_record)?.collect()
    }

    /// Replace user metadata, creating an unknown record when necessary.
    pub fn set_metadata(&self, id: &RepositoryId, metadata: &RepositoryMetadata) -> Result<()> {
        validate_id(id)?;
        self.connection.execute(
            "INSERT INTO repositories (root_id, path, display_name, pinned, archived, notes, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 2)
             ON CONFLICT(root_id, path) DO UPDATE SET display_name=excluded.display_name,
                 pinned=excluded.pinned, archived=excluded.archived, notes=excluded.notes",
            params![id.root_id, native_bytes(id.relative_path.as_os_str()), metadata.display_name,
                metadata.pinned, metadata.archived, metadata.notes],
        )?;
        Ok(())
    }

    /// Atomically apply a complete multi-root scan without changing user metadata.
    ///
    /// An absent record is missing only when the preceding scan used the same
    /// root and policy, discovery had no errors for that root, and traversal
    /// could have reached the path. All other absent records become unknown.
    /// Scope snapshots survive reopening the database. Pass the unfiltered scan.
    pub fn reconcile(&self, fleet: &MultiRootFleet) -> Result<()> {
        let mut roots = HashMap::with_capacity(fleet.roots.len());
        for root in &fleet.roots {
            validate_root_id(&root.id)?;
            if roots.insert(root.id.as_str(), root).is_some() {
                return Err(invalid("duplicate root ID"));
            }
        }
        let mut discovered: HashMap<&str, HashSet<&Path>> = HashMap::new();
        for repository in &fleet.repositories {
            validate_id(&repository.id)?;
            if !roots.contains_key(repository.id.root_id.as_str()) {
                return Err(invalid("repository refers to an unknown root"));
            }
            discovered.entry(&repository.id.root_id).or_default().insert(&repository.id.relative_path);
        }
        let mut incomplete = HashSet::new();
        for error in &fleet.errors {
            validate_root_id(&error.root_id)?;
            if !roots.contains_key(error.root_id.as_str()) {
                return Err(invalid("discovery error refers to an unknown root"));
            }
            incomplete.insert(error.root_id.as_str());
        }

        let tx = self.connection.unchecked_transaction()?;
        let previous: HashMap<String, Vec<u8>> = {
            let mut statement = tx.prepare("SELECT root_id, scope FROM root_scopes")?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<Result<_>>()?
        };
        let scopes: HashMap<&str, Vec<u8>> = roots.iter().map(|(&id, root)| (id, scope(root))).collect();
        let known: Vec<RepositoryRecord> = {
            let mut statement = tx.prepare("SELECT root_id, path, display_name, pinned, archived, notes, state FROM repositories")?;
            let rows = statement.query_map([], read_record)?;
            rows.collect::<Result<_>>()?
        };
        for record in known {
            let root_id = record.id.root_id.as_str();
            let path = record.id.relative_path.as_path();
            let candidates = discovered.get(root_id);
            let state = if candidates.is_some_and(|paths| paths.contains(path)) {
                0
            } else if let Some(root) = roots.get(root_id) {
                if previous.get(root_id) == scopes.get(root_id)
                    && !incomplete.contains(root_id)
                    && within_policy(path, &root.options)
                    && !candidates.is_some_and(|paths| paths.iter().any(|candidate| path != *candidate && path.starts_with(candidate)))
                    && traversal_possible(&root.path, path)
                { 1 } else { 2 }
            } else { 2 };
            tx.execute("UPDATE repositories SET state=?3 WHERE root_id=?1 AND path=?2",
                params![root_id, native_bytes(path.as_os_str()), state])?;
        }
        for repository in &fleet.repositories {
            tx.execute(
                "INSERT INTO repositories (root_id, path, state) VALUES (?1, ?2, 0)
                 ON CONFLICT(root_id, path) DO UPDATE SET state=0",
                params![repository.id.root_id, native_bytes(repository.id.relative_path.as_os_str())],
            )?;
        }
        tx.execute("DELETE FROM root_scopes", [])?;
        for (id, snapshot) in scopes {
            tx.execute("INSERT INTO root_scopes (root_id, scope) VALUES (?1, ?2)", params![id, snapshot])?;
        }
        tx.commit()
    }
}

fn invalid(message: &str) -> rusqlite::Error {
    rusqlite::Error::InvalidParameterName(message.to_owned())
}

fn validate_root_id(id: &str) -> Result<()> {
    if id.is_empty() || id.contains('\0') { Err(invalid("invalid root ID")) } else { Ok(()) }
}

fn validate_id(id: &RepositoryId) -> Result<()> {
    validate_root_id(&id.root_id)?;
    let mut normalized = PathBuf::new();
    for part in id.relative_path.components() {
        match part {
            Component::Normal(name) if !native_contains_nul(name) => normalized.push(name),
            _ => return Err(invalid("repository path must be a normalized relative path")),
        }
    }
    if normalized.as_os_str() != id.relative_path.as_os_str() {
        return Err(invalid("repository path must be a normalized relative path"));
    }
    Ok(())
}

fn within_policy(path: &Path, options: &DiscoveryOptions) -> bool {
    path.components().count() <= options.max_depth && path.components().all(|part| match part {
        Component::Normal(name) => !name.to_string_lossy().starts_with('.') && !options.exclude_dirs.iter().any(|excluded| excluded == name),
        _ => false,
    })
}

// An existing symlink, mount boundary, or inaccessible ancestor can prevent
// traversal without a discovery error. A missing component is itself evidence
// that the rest of the path was not reachable.
fn traversal_possible(root: &Path, relative: &Path) -> bool {
    if relative.as_os_str().is_empty() { return true; }
    let root_metadata = match std::fs::metadata(root) {
        Ok(metadata) => metadata,
        Err(_) => return false,
    };
    let mut path = root.to_path_buf();
    for component in relative.components() {
        path.push(component.as_os_str());
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() || !same_device(&root_metadata, &metadata) => return false,
            Ok(_) => {},
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
            Err(_) => return false,
        }
    }
    true
}

#[cfg(unix)]
fn same_device(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev()
}
#[cfg(not(unix))]
fn same_device(_: &std::fs::Metadata, _: &std::fs::Metadata) -> bool { false }

// Length framing preserves native paths and every option without ambiguity.
fn scope(root: &RootConfig) -> Vec<u8> {
    fn append(output: &mut Vec<u8>, bytes: &[u8]) {
        output.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        output.extend_from_slice(bytes);
    }
    let mut output = Vec::new();
    append(&mut output, &native_bytes(root.path.as_os_str()));
    output.extend_from_slice(&(root.options.max_depth as u128).to_le_bytes());
    output.extend_from_slice(&(root.options.exclude_dirs.len() as u64).to_le_bytes());
    for exclusion in &root.options.exclude_dirs { append(&mut output, &native_bytes(exclusion)); }
    output
}

#[cfg(unix)]
fn native_bytes(value: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    value.as_bytes().to_vec()
}
#[cfg(unix)]
fn native_from_bytes(value: Vec<u8>) -> Option<OsString> {
    use std::os::unix::ffi::OsStringExt;
    Some(OsString::from_vec(value))
}
#[cfg(unix)]
fn native_contains_nul(value: &OsStr) -> bool {
    use std::os::unix::ffi::OsStrExt;
    value.as_bytes().contains(&0)
}

#[cfg(windows)]
fn native_bytes(value: &OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    value.encode_wide().flat_map(u16::to_le_bytes).collect()
}
#[cfg(windows)]
fn native_from_bytes(value: Vec<u8>) -> Option<OsString> {
    use std::os::windows::ffi::OsStringExt;
    if value.len() % 2 != 0 { return None; }
    let wide: Vec<u16> = value.chunks_exact(2).map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]])).collect();
    Some(OsString::from_wide(&wide))
}
#[cfg(windows)]
fn native_contains_nul(value: &OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    value.encode_wide().any(|unit| unit == 0)
}

fn read_record(row: &rusqlite::Row<'_>) -> Result<RepositoryRecord> {
    let bytes: Vec<u8> = row.get(1)?;
    let path = native_from_bytes(bytes).ok_or_else(|| rusqlite::Error::FromSqlConversionFailure(
        1, rusqlite::types::Type::Blob, Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid native path")),
    ))?;
    let state = match row.get::<_, i64>(6)? {
        0 => RepositoryState::Active,
        1 => RepositoryState::Missing,
        2 => RepositoryState::Unknown,
        value => return Err(rusqlite::Error::IntegralValueOutOfRange(6, value)),
    };
    let id = RepositoryId { root_id: row.get(0)?, relative_path: PathBuf::from(path) };
    validate_id(&id)?;
    Ok(RepositoryRecord {
        id,
        metadata: RepositoryMetadata { display_name: row.get(2)?, pinned: row.get(3)?, archived: row.get(4)?, notes: row.get(5)? },
        state,
    })
}
