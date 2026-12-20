use std::io;
use std::path::Path;
use std::process::Command;

 use crate::git::{output, output_with_status};

/// The changes to compare when reading a repository diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    /// Compare the index with HEAD, or the empty tree for an unborn HEAD.
    Staged,
    /// Compare the working tree with the index.
    Unstaged,
}

/// Read a repository-wide Git patch for staged or unstaged tracked changes.
///
/// Untracked files are not included. The patch is returned as bytes because
/// paths and file content need not be UTF-8. External diff and text-conversion
/// commands are disabled. Binary files may be represented by a summary rather
/// than a patch. Failed or oversized queries return an error.
pub fn diff(path: impl AsRef<Path>, kind: DiffKind) -> io::Result<Vec<u8>> {
    run_diff(diff_command(path.as_ref()), kind, None)
}

/// Read a staged or unstaged patch for one repository-relative path.
///
/// The path is treated literally, including Git pathspec metacharacters. A
/// directory selects its descendants. Absolute paths, parent traversal, and
/// empty paths are rejected. Other diff behaviour is the same as [`diff`].
pub fn diff_path(path: impl AsRef<Path>, kind: DiffKind, relative_path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    let relative_path = relative_path.as_ref();
     validate_path(relative_path)?;
     run_diff(diff_command(path.as_ref()), kind, Some(relative_path))
 }
 
 /// Show one working-tree file as an addition against `/dev/null`, without
 /// staging it. Supply the repository root and a relative path from
 /// [`crate::Status::untracked`]. This does not recheck tracking status.
 /// Directories and special files are rejected; symlinks show the link target.
 pub fn diff_untracked_path(root: impl AsRef<Path>, relative_path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
     untracked_diff(root.as_ref(), relative_path.as_ref(), diff_command(root.as_ref()))
 }

/// Render a single path with a trusted Git external diff command.
/// Pass `None` for an untracked file. Git may interpret `renderer` with a
/// shell, so never build it from repository content or file names.
pub fn external_diff_path(root: &Path, kind: Option<DiffKind>, path: &Path, renderer: &str) -> io::Result<Vec<u8>> {
    let mut command = diff_command(root);
    command.arg("--ext-diff").env("GIT_EXTERNAL_DIFF", renderer);
    match kind {
        Some(kind) => {
            validate_path(path)?;
            run_diff(command, kind, Some(path))
        }
        None => untracked_diff(root, path, command),
    }
}

fn untracked_diff(root: &Path, relative_path: &Path, mut command: Command) -> io::Result<Vec<u8>> {
     validate_path(relative_path)?;
     let mut path = root.to_path_buf();
     for component in relative_path.parent().unwrap().components() {
         path.push(component);
         if !path.symlink_metadata()?.is_dir() {
             return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected a directory, not a symlink or file"));
         }
     }
     path.push(relative_path.file_name().unwrap());
     let kind = path.symlink_metadata()?.file_type();
     if !kind.is_file() && !kind.is_symlink() {
         return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected a file or symlink"));
     }
 
     // A bare "-" reads stdin. Exit 1 means Git found differences.
     command.args(["--no-index", "--", "/dev/null"]).arg(Path::new(".").join(relative_path));
     output_with_status(&mut command, "diff --no-index", |exit| exit.success() || exit.code() == Some(1))
 }
 
 fn validate_path(relative_path: &Path) -> io::Result<()> {
    if relative_path.as_os_str().is_empty()
        || !relative_path.components().all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "diff path must be a nonempty repository-relative path"));
    }
     Ok(())
 }
 
 fn diff_command(path: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(path)
        .args(["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-relative"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
     command
 }
 
 fn run_diff(mut command: Command, kind: DiffKind, relative_path: Option<&Path>) -> io::Result<Vec<u8>> {
    if kind == DiffKind::Staged { command.arg("--cached"); }
    if let Some(relative_path) = relative_path {
        let mut pathspec = std::ffi::OsString::from(":(top,literal)");
        pathspec.push(relative_path);
        command.arg("--").arg(pathspec)
            .env_remove("GIT_LITERAL_PATHSPECS")
            .env_remove("GIT_GLOB_PATHSPECS")
            .env_remove("GIT_NOGLOB_PATHSPECS")
            .env_remove("GIT_ICASE_PATHSPECS");
    }
    output(&mut command, "diff")
}
