use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
#[cfg(test)]
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use fleet_core::{DiscoveryOptions, RootConfig};
#[cfg(test)]
use fleet_core::MultiRootFleet;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    #[serde(default)]
    roots: Vec<StoredRoot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protected_branches: Option<Vec<String>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StoredRoot {
    id: String,
    path: String,
    max_depth: usize,
    #[serde(default)]
    exclude_dirs: Vec<String>,
}

fn config_path() -> Result<PathBuf, String> {
    let base = match env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        Some(value) => {
            let path = PathBuf::from(value);
            if !path.is_absolute() {
                return Err("XDG_CONFIG_HOME must be an absolute path".into());
            }
            path
        }
        None => {
            let home = env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .ok_or("cannot locate configuration: HOME is not set")?;
            let home = PathBuf::from(home);
            if !home.is_absolute() {
                return Err("HOME must be an absolute path".into());
            }
            home.join(".config")
        }
    };
    Ok(base.join("lazyfleet").join("config.toml"))
}

pub fn load() -> Result<Vec<RootConfig>, String> {
    load_from(&config_path()?)
}

fn read_config(path: &Path) -> Result<Option<ConfigFile>, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot read configuration {}: {error}", path.display())),
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|error| format!("invalid configuration {}: {error}", path.display()))
}

pub fn protected_branches() -> Result<Vec<String>, String> {
    protected_branches_from(&config_path()?)
}

fn protected_branches_from(path: &Path) -> Result<Vec<String>, String> {
    read_config(path)?
        .and_then(|config| config.protected_branches)
        .ok_or_else(|| format!("protected_branches is not configured in {}", path.display()))
}

fn load_from(path: &Path) -> Result<Vec<RootConfig>, String> {
    let Some(config) = read_config(path)? else {
        return Ok(Vec::new());
    };
    Ok(config.roots.into_iter().map(|root| RootConfig {
        id: root.id,
        path: PathBuf::from(root.path),
        options: DiscoveryOptions {
            max_depth: root.max_depth,
            exclude_dirs: root.exclude_dirs.into_iter().map(OsString::from).collect(),
        },
    }).collect())
}

pub fn save(roots: &[RootConfig]) -> Result<(), String> {
    save_to(&config_path()?, roots)
}

fn save_to(path: &Path, roots: &[RootConfig]) -> Result<(), String> {
    let roots = roots.iter().map(|root| {
        let path = root.path.to_str().ok_or_else(|| {
            format!("root {:?} has a non-UTF-8 path that cannot be saved", root.id)
        })?;
        let exclude_dirs = root.options.exclude_dirs.iter().map(|name| {
            name.to_str().map(str::to_owned).ok_or_else(|| {
                format!("root {:?} has a non-UTF-8 exclusion that cannot be saved", root.id)
            })
        }).collect::<Result<Vec<_>, _>>()?;
        Ok(StoredRoot {
            id: root.id.clone(),
            path: path.to_owned(),
            max_depth: root.options.max_depth,
            exclude_dirs,
        })
    }).collect::<Result<Vec<_>, String>>()?;
    let protected_branches = read_config(path)?.and_then(|config| config.protected_branches);
    let text = toml::to_string_pretty(&ConfigFile { roots, protected_branches })
        .map_err(|error| format!("cannot encode configuration: {error}"))?;
    let directory = path.parent().ok_or("configuration path has no parent directory")?;
    fs::create_dir_all(directory)
        .map_err(|error| format!("cannot create configuration directory {}: {error}", directory.display()))?;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let (temporary, mut file) = loop {
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = directory.join(format!(".config.toml.{}.{}.tmp", std::process::id(), sequence));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&temporary) {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("cannot create temporary configuration in {}: {error}", directory.display())),
        }
    };
    let result = (|| -> io::Result<()> {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(format!("cannot save configuration {}: {error}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
pub fn scan(roots: &[RootConfig]) -> Result<MultiRootFleet, String> {
    let workers = std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
    fleet_core::scan_roots(roots, workers).map_err(|error| format!("cannot scan roots: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = env::temp_dir().join(format!("lazyfleet-config-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn root(id: &str, path: PathBuf, max_depth: usize, excludes: &[&str]) -> RootConfig {
        RootConfig {
            id: id.into(),
            path,
            options: DiscoveryOptions {
                max_depth,
                exclude_dirs: excludes.iter().copied().map(OsString::from).collect(),
            },
        }
    }

    #[test]
    fn persistence_round_trips_multiple_roots_and_empty_configuration() {
        let dir = TempDir::new();
        let path = dir.0.join("config/config.toml");
        assert!(load_from(&path).unwrap().is_empty());
        let roots = vec![
            root("personal", dir.0.join("one"), 3, &["build", "vendor"]),
            root("work", dir.0.join("two"), 0, &[]),
        ];
        save_to(&path, &roots).unwrap();
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.len(), 2);
        for (actual, expected) in loaded.iter().zip(&roots) {
            assert_eq!(actual.id, expected.id);
            assert_eq!(actual.path, expected.path);
            assert_eq!(actual.options.max_depth, expected.options.max_depth);
            assert_eq!(actual.options.exclude_dirs, expected.options.exclude_dirs);
        }
        save_to(&path, &[]).unwrap();
        assert!(load_from(&path).unwrap().is_empty());
    }

    #[test]
    fn protected_branch_policy_requires_explicit_configuration() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        assert!(protected_branches_from(&path).unwrap_err().contains("not configured"));
        fs::write(&path, "roots = []\n").unwrap();
        assert!(protected_branches_from(&path).unwrap_err().contains("not configured"));
        fs::write(&path, "protected_branches = []\n").unwrap();
        assert_eq!(protected_branches_from(&path).unwrap(), Vec::<String>::new());
        fs::write(&path, "protected_branches = [\"main\", \"release\"]\n").unwrap();
        assert_eq!(protected_branches_from(&path).unwrap(), vec!["main", "release"]);
    }

    #[test]
    fn saving_roots_preserves_protected_branch_policy() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        for policy in ["[]", "[\"main\", \"release\"]"] {
            fs::write(&path, format!("protected_branches = {policy}\n")).unwrap();
            let expected = protected_branches_from(&path).unwrap();
            save_to(&path, &[root("work", dir.0.clone(), 2, &[])]).unwrap();
            assert_eq!(protected_branches_from(&path).unwrap(), expected);
            assert_eq!(load_from(&path).unwrap()[0].id, "work");
            save_to(&path, &[]).unwrap();
            assert_eq!(protected_branches_from(&path).unwrap(), expected);
        }
    }

    #[test]
    fn saving_roots_does_not_overwrite_invalid_or_unknown_configuration() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        for text in ["protected_branches = [", "unknown = 1\n"] {
            fs::write(&path, text).unwrap();
            assert!(protected_branches_from(&path).is_err());
            assert!(save_to(&path, &[]).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn scan_propagates_invalid_roots_and_duplicate_ids() {
        let dir = TempDir::new();
        assert!(scan(&[root("missing", dir.0.join("missing"), 1, &[])]).is_err());
        fs::create_dir(dir.0.join("one")).unwrap();
        fs::create_dir(dir.0.join("two")).unwrap();
        assert!(scan(&[
            root("same", dir.0.join("one"), 1, &[]),
            root("same", dir.0.join("two"), 1, &[]),
        ]).is_err());
    }

    #[test]
    fn scan_preserves_ids_depth_and_exclusions() {
        let dir = TempDir::new();
        for name in ["one/skip/.git", "one/keep/.git", "two/nested/.git"] {
            fs::create_dir_all(dir.0.join(name)).unwrap();
        }
        let fleet = scan(&[
            root("first", dir.0.join("one"), 1, &["skip"]),
            root("second", dir.0.join("two"), 0, &[]),
        ]).unwrap();
        assert!(fleet.errors.is_empty());
        assert_eq!(fleet.repositories.len(), 1);
        assert_eq!(fleet.repositories[0].id.root_id, "first");
        assert_eq!(fleet.repositories[0].id.relative_path, PathBuf::from("keep"));
        let empty = scan(&[root("empty", dir.0.join("two"), 0, &[])]).unwrap();
        assert!(empty.repositories.is_empty());
        assert!(empty.errors.is_empty());
    }

    #[test]
    fn invalid_toml_is_reported() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        fs::write(&path, "not valid = [").unwrap();
        assert!(load_from(&path).unwrap_err().contains("invalid configuration"));
    }
    #[cfg(unix)]
    #[test]
    fn scan_retains_incomplete_discovery_errors() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new();
        symlink(dir.0.join("absent"), dir.0.join("broken")).unwrap();
        let fleet = scan(&[root("source", dir.0.clone(), 1, &[])]).unwrap();
        assert!(fleet.repositories.is_empty());
        assert_eq!(fleet.errors.len(), 1);
        assert_eq!(fleet.errors[0].root_id, "source");
        assert_eq!(fleet.errors[0].error.path, fs::canonicalize(&dir.0).unwrap().join("broken"));
    }


    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_and_exclusions_are_rejected_without_overwriting() {
        use std::os::unix::ffi::OsStringExt;
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        save_to(&path, &[root("valid", dir.0.clone(), 1, &[])]).unwrap();
        let invalid = OsString::from_vec(vec![0xff]);
        let error = save_to(&path, &[root("bad", PathBuf::from(&invalid), 1, &[])]).unwrap_err();
        assert!(error.contains("non-UTF-8 path"));
        let mut bad_exclusion = root("bad", dir.0.clone(), 1, &[]);
        bad_exclusion.options.exclude_dirs.push(invalid);
        assert!(save_to(&path, &[bad_exclusion]).unwrap_err().contains("non-UTF-8 exclusion"));
        assert_eq!(load_from(&path).unwrap()[0].id, "valid");
    }
}
