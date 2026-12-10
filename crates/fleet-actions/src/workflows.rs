//! Confirmed single-repository workflows. Git hooks, credential helpers and
//! configured transports can run arbitrary code; disabling terminal prompts
//! does not prevent helpers from interacting with the user.
//!
//! Operations are not transactional. Git can change a repository or remote
//! before reporting an error (in particular, stash apply may leave conflicts,
//! and a push may succeed remotely before the connection fails). Callers must
//! inspect state after an error. Preconditions can race other processes;
//! callers must coordinate concurrent writers if they require stronger
//! guarantees. No process-wide locking is provided. Stash pop and drop are not
//! provided because Git cannot atomically delete a particular reflog entry.

use std::path::Path;

use crate::{git, working_tree, ActionError};

/// A mutation to perform in a working tree.
#[derive(Debug, Clone)]
pub enum Workflow {
    /// Commit the current index without staging additional files.
    Commit { message: String },
    /// Switch to an existing local branch, without discarding local changes.
    Checkout { branch: String },
    /// Stash tracked changes, optionally including untracked files. Ignored
    /// files are never included. This removes the stashed changes from the tree.
    StashPush { message: Option<String>, include_untracked: bool },
    /// Apply an immutable stash object without removing it. Pass the full
    /// object ID, not a reflog index, which can change concurrently.
    StashApply { object_id: String },
    /// Push HEAD to the named branch on the specified remote or URL. This never
    /// requests a forced update or implicitly pushes tags or other branches.
    Push { remote: String, branch: String },
}

/// Execute one workflow. Confirmation is checked before invoking Git.
///
/// `path` may be a working tree or a directory inside one, including a native
/// non-UTF-8 path. Git failures are returned as [`ActionError::Git`]; an error
/// does not imply that the workflow had no effects.
pub fn execute(path: &Path, workflow: &Workflow, confirmed: bool) -> Result<(), ActionError> {
    if !confirmed {
        return Err(ActionError::ConfirmationRequired);
    }
    let root = working_tree(path)?;
    match workflow {
        Workflow::Commit { message } => {
            if message.trim().is_empty() {
                return Err(ActionError::Preflight("commit message is empty".into()));
            }
            git(&root, ["commit", "-m", message.as_str()]).map_err(ActionError::Git)?;
        }
        Workflow::Checkout { branch } => {
            let full_ref = branch_ref(&root, branch)?;
            git(&root, ["show-ref", "--verify", "--quiet", full_ref.as_str()])
                .map_err(|e| ActionError::Preflight(format!("local branch not found: {e}")))?;
            git(&root, ["switch", "--no-guess", "--", branch.as_str()]).map_err(ActionError::Git)?;
        }
        Workflow::StashPush { message, include_untracked } => {
            let mut args = vec!["stash", "push"];
            if *include_untracked { args.push("--include-untracked"); }
            if let Some(message) = message {
                args.extend(["-m", message.as_str()]);
            }
            git(&root, args).map_err(ActionError::Git)?;
        }
        Workflow::StashApply { object_id } => {
            if !matches!(object_id.len(), 40 | 64) || !object_id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(ActionError::Preflight("expected a full stash object ID".into()));
            }
            git(&root, ["stash", "apply", object_id.as_str()]).map_err(ActionError::Git)?;
        }
        Workflow::Push { remote, branch } => {
            if remote.is_empty() || remote.starts_with('-') {
                return Err(ActionError::Preflight("invalid remote".into()));
            }
            let full_ref = branch_ref(&root, branch)?;
            let refspec = format!("HEAD:{full_ref}");
            git(&root, ["push", "--no-force", "--no-mirror", "--no-follow-tags", "--no-recurse-submodules", "--", remote.as_str(), refspec.as_str()])
                .map_err(ActionError::Git)?;
        }
    }
    Ok(())
}

fn branch_ref(root: &Path, branch: &str) -> Result<String, ActionError> {
    if branch.is_empty() || branch.starts_with('-') {
        return Err(ActionError::Preflight("invalid branch name".into()));
    }
    let full_ref = format!("refs/heads/{branch}");
    git(root, ["check-ref-format", full_ref.as_str()])
        .map_err(|e| ActionError::Preflight(format!("invalid branch name: {e}")))?;
    Ok(full_ref)
}
