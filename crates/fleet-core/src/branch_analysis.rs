use std::io;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::branches::{branches, Branch};
use crate::git::output;

/// Explicit policy for evaluating local branches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchPolicy {
    /// Default branch names in merge-target priority order. Every listed name
    /// is protected, whether or not it is selected as the merge target.
    pub default_branches: Vec<String>,
    /// Additional exact branch names to protect.
    pub protected_branches: Vec<String>,
    /// Minimum age at which a branch is stale.
    pub stale_after: Duration,
    /// Reference Unix timestamp in seconds.
    pub now: i64,
}

/// The result of comparing a local branch tip with the chosen default tip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeState {
    /// The branch tip is an ancestor of the default tip, including equality.
    Merged,
    /// The branch tip is not an ancestor of the default tip.
    Unmerged,
    /// No default exists or the available history cannot establish ancestry.
    Unknown,
}

/// Policy and ancestry facts for one local branch, not a deletion recommendation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchAnalysis {
    /// The enumerated branch and its pinned tip.
    pub branch: Branch,
    /// Signed seconds since the tip's committer timestamp, saturating at the
    /// limits of `i64`; future timestamps produce negative ages.
    pub age_seconds: i64,
    /// Whether the age meets or exceeds the policy threshold.
    pub is_stale: bool,
    /// Whether the name appears in the policy's default list.
    pub is_default: bool,
    /// Whether the name appears in either policy name list.
    pub is_protected: bool,
    /// Ancestry relative to the first existing default in policy order.
    pub merge_state: MergeState,
}

/// Analyse local branches without changing the repository.
///
/// The first existing name in `default_branches` supplies the merge target;
/// there is no implicit default. All listed default names are protected, as are
/// exact matches in `protected_branches`. Age uses the tip's committer time and
/// the supplied reference time. A future-dated tip is never stale. Fractional
/// thresholds are compared precisely against the whole-second age.
///
/// Ancestry uses the commit IDs captured during branch enumeration, rather than
/// resolving branch names again. Without an existing default the merge state is
/// unknown. In a shallow repository a positive ancestry result is conclusive,
/// but a negative result is unknown because history may be missing. Git queries
/// are separate and do not form an atomic snapshot. Enumeration, Git operation,
/// and invalid output errors are returned instead of being treated as unmerged.
/// This function reports facts only; it does not recommend or delete branches.
pub fn analyse_branches(path: impl AsRef<Path>, policy: &BranchPolicy) -> io::Result<Vec<BranchAnalysis>> {
    let path = path.as_ref();
    let branches = branches(path)?;
    let target = policy.default_branches.iter()
        .find_map(|name| branches.iter().find(|branch| branch.name == *name))
        .map(|branch| branch.tip.clone());
    let shallow = if target.is_some() { is_shallow(path)? } else { false };

    branches.into_iter().map(|branch| {
        let age_seconds = policy.now.saturating_sub(branch.last_commit_time);
        let threshold = u128::from(policy.stale_after.as_secs())
            + u128::from(policy.stale_after.subsec_nanos() != 0);
        let is_stale = age_seconds >= 0 && age_seconds as u128 >= threshold;
        let is_default = policy.default_branches.iter().any(|name| name == &branch.name);
        let is_protected = is_default || policy.protected_branches.iter().any(|name| name == &branch.name);
        let merge_state = match &target {
            Some(target) => merge_state(path, &branch.tip, target, shallow)?,
            None => MergeState::Unknown,
        };
        Ok(BranchAnalysis { branch, age_seconds, is_stale, is_default, is_protected, merge_state })
    }).collect()
}

fn is_shallow(path: &Path) -> io::Result<bool> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path).args(["rev-parse", "--is-shallow-repository"])
        .env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0");
    match output(&mut command, "rev-parse")?.as_slice() {
        b"true\n" => Ok(true),
        b"false\n" => Ok(false),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "invalid Git shallow repository status")),
    }
}

fn merge_state(path: &Path, branch: &str, target: &str, shallow: bool) -> io::Result<MergeState> {
    let result = Command::new("git").arg("-C").arg(path)
        .args(["merge-base", "--is-ancestor", branch, target])
        .env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1").output()?;
    match result.status.code() {
        Some(0) => Ok(MergeState::Merged),
        Some(1) if shallow => Ok(MergeState::Unknown),
        Some(1) => Ok(MergeState::Unmerged),
        _ => Err(io::Error::other(format!("git merge-base failed ({}): {}", result.status, String::from_utf8_lossy(&result.stderr).trim()))),
    }
}
