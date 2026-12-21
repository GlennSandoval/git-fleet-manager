//! Explicitly confirmed, independent Git actions on local working trees.
//!
//! Pull and fetch can access the network and run Git hooks and helpers. Git's
//! terminal credential prompts are disabled, but external helpers may have
//! their own interaction or side effects. Confirmation is the application's
//! responsibility; preflights can race other processes and do not make a fleet
//! operation transactional.

/// Background fetches of configured remotes.
pub mod fetch;
/// Confirmed staging and unstaging operations.
pub mod staging;
/// Confirmed repository workflow operations.
pub mod workflows;

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const OUTPUT_LIMIT: u64 = 16 * 1024 * 1024;
const ERROR_LIMIT: usize = 64 * 1024;

/// Branches that must not be deleted. Include every default branch in this
/// list; the library does not infer a default from remote configuration.
#[derive(Debug, Clone, Default)]
pub struct ActionPolicy {
    /// Exact local branch names, without `refs/heads/`.
    pub protected_branches: Vec<String>,
}

/// An operation to perform independently on each repository.
#[derive(Debug, Clone)]
pub enum Action {
    /// Fast-forward the current branch from its configured upstream.
    Pull,
    /// Delete a local branch only if Git considers it safely merged.
    DeleteBranch(String),
    /// List untracked, non-ignored files without deleting anything.
    CleanPreview,
}

/// The result for one supplied path, preserved exactly as supplied.
#[derive(Debug)]
pub struct ActionResult {
    /// Input working-tree path.
    pub path: PathBuf,
    /// Independent success or failure for this path.
    pub outcome: Result<ActionOutput, ActionError>,
}

/// Successful action output.
#[derive(Debug)]
pub enum ActionOutput {
    /// The pull completed successfully.
    Pulled,
    /// The local branch was deleted.
    BranchDeleted,
    /// Untracked file paths relative to the working-tree root. Nested Git
    /// repositories are not traversed; ambiguous previews fail instead.
    CleanPreview(Vec<PathBuf>),
}

/// Failure of a single repository action.
#[derive(Debug)]
pub enum ActionError {
    /// The requested mutation was not explicitly confirmed.
    ConfirmationRequired,
    /// The requested branch is protected by the supplied policy.
    ProtectedBranch,
    /// The target or an action safety prerequisite is invalid.
    Preflight(String),
    /// Git could not complete the operation.
    Git(String),
}

/// Execute sequentially, retaining input order and reporting errors per path.
///
/// Paths may name a working tree or a directory within one. Mutations require
/// `confirmed`; preview does not. Partial success is possible, including when
/// a later repository fails. Preview reports individual files rather than the
/// directory summaries printed by `git clean -nd`; it never removes files.
pub fn execute(paths: &[PathBuf], action: &Action, policy: &ActionPolicy, confirmed: bool) -> Vec<ActionResult> {
    paths.iter().map(|path| ActionResult {
        path: path.clone(),
        outcome: execute_one(path, action, policy, confirmed),
    }).collect()
}

fn execute_one(path: &Path, action: &Action, policy: &ActionPolicy, confirmed: bool) -> Result<ActionOutput, ActionError> {
    if !confirmed && !matches!(action, Action::CleanPreview) {
        return Err(ActionError::ConfirmationRequired);
    }
    if let Action::DeleteBranch(branch) = action {
        if policy.protected_branches.iter().any(|protected| protected == branch) {
            return Err(ActionError::ProtectedBranch);
        }
    }
    let root = working_tree(path)?;
    match action {
        Action::Pull => {
            let status = git(&root, ["status", "--porcelain=v1", "-z", "--untracked-files=normal", "--ignore-submodules=none"])
                .map_err(ActionError::Preflight)?;
            if !status.is_empty() {
                return Err(ActionError::Preflight("working tree is not clean".into()));
            }
            git(&root, ["symbolic-ref", "--quiet", "HEAD"])
                .map_err(|e| ActionError::Preflight(format!("HEAD is not on a branch: {e}")))?;
            git(&root, ["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"])
                .map_err(|e| ActionError::Preflight(format!("branch has no configured upstream: {e}")))?;
            git(&root, ["pull", "--ff-only", "--no-rebase", "--no-edit"])
                .map_err(ActionError::Git)?;
            Ok(ActionOutput::Pulled)
        }
        Action::DeleteBranch(branch) => {
            if branch.is_empty() || branch.starts_with('-') {
                return Err(ActionError::Preflight("invalid local branch name".into()));
            }
            let full_ref = format!("refs/heads/{branch}");
            git(&root, ["check-ref-format", full_ref.as_str()])
                .map_err(|e| ActionError::Preflight(format!("invalid local branch name: {e}")))?;
            git(&root, ["show-ref", "--verify", "--quiet", full_ref.as_str()])
                .map_err(|e| ActionError::Preflight(format!("local branch not found: {e}")))?;
            git(&root, ["branch", "-d", "--", branch.as_str()]).map_err(ActionError::Git)?;
            Ok(ActionOutput::BranchDeleted)
        }
        Action::CleanPreview => {
            git(&root, ["clean", "-nd"]).map_err(ActionError::Git)?;
            let bytes = git(&root, ["ls-files", "--others", "--exclude-standard", "-z"]).map_err(ActionError::Git)?;
            if !bytes.is_empty() && !bytes.ends_with(&[0]) {
                return Err(ActionError::Git("invalid NUL-delimited Git output".into()));
            }
            let mut paths = Vec::new();
            for entry in bytes.split(|byte| *byte == 0).filter(|entry| !entry.is_empty()) {
                if entry.ends_with(b"/") {
                    continue;
                }
                paths.push(path_from_bytes(entry).map_err(ActionError::Git)?);
            }
            Ok(ActionOutput::CleanPreview(paths))
        }
    }
}

fn working_tree(path: &Path) -> Result<PathBuf, ActionError> {
    let mut bytes = git(path, ["rev-parse", "--path-format=absolute", "--show-toplevel"])
        .map_err(|e| ActionError::Preflight(format!("invalid working tree: {e}")))?;
    if bytes.pop() != Some(b'\n') || bytes.is_empty() {
        return Err(ActionError::Preflight("invalid working-tree root".into()));
    }
    let root = path_from_bytes(&bytes).map_err(ActionError::Preflight)?;
    if !root.is_absolute() {
        return Err(ActionError::Preflight("Git returned a relative working-tree root".into()));
    }
    Ok(root)
}

fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(PathBuf::from(OsString::from_vec(bytes.to_vec())))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(bytes.to_vec()).map(PathBuf::from).map_err(|e| e.to_string())
    }
}

fn git_command(path: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "Never")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR").env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null());
    command
}

fn git<I, S>(path: &Path, args: I) -> Result<Vec<u8>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = git_command(path);
    command.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let mut stderr = child.stderr.take().expect("piped stderr");
    let reader = std::thread::spawn(move || -> io::Result<Vec<u8>> {
        let mut captured = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            let n = stderr.read(&mut buffer)?;
            if n == 0 { break; }
            let keep = n.min(ERROR_LIMIT.saturating_sub(captured.len()));
            captured.extend_from_slice(&buffer[..keep]);
        }
        Ok(captured)
    });
    let mut output = Vec::new();
    let read = child.stdout.take().expect("piped stdout").take(OUTPUT_LIMIT + 1).read_to_end(&mut output);
    if read.is_err() || output.len() as u64 > OUTPUT_LIMIT { let _ = child.kill(); }
    let status = child.wait().map_err(|e| e.to_string())?;
    let stderr = reader.join().map_err(|_| "Git stderr reader failed".to_string())?
        .map_err(|e| e.to_string())?;
    read.map_err(|e| e.to_string())?;
    if output.len() as u64 > OUTPUT_LIMIT { return Err("Git output exceeds size limit".into()); }
    if !status.success() {
        return Err(format!("Git failed ({status}): {}", String::from_utf8_lossy(&stderr).trim()));
    }
    Ok(output)
}
