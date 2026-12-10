use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use fleet_core::{analyse_branches, BranchAnalysis, BranchPolicy, MergeState};

static NEXT_REPO: AtomicUsize = AtomicUsize::new(0);

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "fleet-branch-analysis-{}-{}",
            std::process::id(),
            NEXT_REPO.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        let repo = Self(path);
        repo.git(&["init", "-q"]);
        repo.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@example.com"]);
        repo.git(&["config", "gc.auto", "0"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git").arg("-C").arg(&self.0).args(args).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, timestamp: i64, author_timestamp: i64) -> String {
        let output = Command::new("git")
            .arg("-C").arg(&self.0)
            .args(["commit", "--allow-empty", "-qm", "test"])
            .env("GIT_COMMITTER_DATE", format!("{timestamp} +0000"))
            .env("GIT_AUTHOR_DATE", format!("{author_timestamp} +0000"))
            .output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        self.git(&["rev-parse", "HEAD"])
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn policy(defaults: &[&str], protected: &[&str], now: i64, stale_after: u64) -> BranchPolicy {
    BranchPolicy {
        default_branches: defaults.iter().map(|name| (*name).to_owned()).collect(),
        protected_branches: protected.iter().map(|name| (*name).to_owned()).collect(),
        stale_after: Duration::from_secs(stale_after),
        now,
    }
}

fn branch<'a>(analyses: &'a [BranchAnalysis], name: &str) -> &'a BranchAnalysis {
    analyses.iter().find(|analysis| analysis.branch.name == name).unwrap()
}

#[test]
fn analyses_current_protection_and_ancestry_using_first_existing_default() {
    let repo = Repo::new();
    let base = repo.commit(1_700_000_000, 1_600_000_000);
    repo.git(&["branch", "merged"]);
    repo.git(&["branch", "protected"]);
    repo.git(&["branch", "protected-child"]);
    repo.git(&["branch", "other-default"]);
    repo.commit(1_700_000_010, 1_600_000_000);
    let main_tip = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["checkout", "-qb", "feature", &base]);
    let feature_tip = repo.commit(1_700_000_020, 1_600_000_000);

    let analyses = analyse_branches(&repo.0, &policy(
        &["missing", "main", "other-default"], &["protected"], 1_700_000_030, 15,
    )).unwrap();
    assert_eq!(analyses.len(), 6);
    let feature = branch(&analyses, "feature");
    assert_eq!(feature.branch.tip, feature_tip);
    assert!(feature.branch.is_current);
    assert!(!feature.is_default && !feature.is_protected);
    assert_eq!(feature.merge_state, MergeState::Unmerged);
    assert_eq!(feature.age_seconds, 10);
    assert!(!feature.is_stale);
    let main = branch(&analyses, "main");
    assert_eq!(main.branch.tip, main_tip);
    assert!(!main.branch.is_current);
    assert!(main.is_default && main.is_protected);
    assert_eq!(main.merge_state, MergeState::Merged);
    assert_eq!(main.age_seconds, 20);
    assert!(main.is_stale);
    assert_eq!(branch(&analyses, "merged").merge_state, MergeState::Merged);
    assert!(branch(&analyses, "protected").is_protected);
    assert!(!branch(&analyses, "protected-child").is_protected);
    let other = branch(&analyses, "other-default");
    assert!(other.is_default && other.is_protected);
    assert_eq!(other.merge_state, MergeState::Merged);
}

#[test]
fn missing_or_empty_defaults_never_assume_a_merge_target() {
    let repo = Repo::new();
    repo.commit(1_700_000_000, 1_700_000_000);
    repo.git(&["branch", "topic"]);
    for defaults in [&[][..], &["absent"][..]] {
        let analyses = analyse_branches(&repo.0, &policy(defaults, &["topic"], 1_700_000_000, 1)).unwrap();
        assert_eq!(analyses.len(), 2);
        assert!(analyses.iter().all(|item| item.merge_state == MergeState::Unknown && !item.is_default));
        assert!(branch(&analyses, "topic").is_protected);
        assert!(!branch(&analyses, "main").is_protected);
    }
}

#[test]
fn uses_signed_committer_age_and_inclusive_threshold() {
    let repo = Repo::new();
    repo.commit(1_700_000_000, 1_600_000_000);
    repo.git(&["branch", "boundary"]);
    repo.commit(1_700_000_001, 1_600_000_000);
    repo.git(&["branch", "recent"]);
    repo.commit(1_700_000_011, 1_600_000_000);
    let analyses = analyse_branches(&repo.0, &policy(&["main"], &[], 1_700_000_010, 10)).unwrap();
    for (name, age, stale) in [("boundary", 10, true), ("recent", 9, false), ("main", -1, false)] {
        let item = branch(&analyses, name);
        assert_eq!(item.age_seconds, age);
        assert_eq!(item.is_stale, stale);
    }
    let zero = analyse_branches(&repo.0, &policy(&["main"], &[], 1_700_000_011, 0)).unwrap();
    assert!(branch(&zero, "main").is_stale);
    let future = analyse_branches(&repo.0, &policy(&["main"], &[], 1_700_000_010, 0)).unwrap();
    assert!(!branch(&future, "main").is_stale);
}

#[test]
fn reports_enumeration_errors_and_handles_unborn_and_detached_head() {
    let repo = Repo::new();
    let policy = policy(&["main"], &[], 1_700_000_000, 0);
    assert!(analyse_branches(repo.0.join("missing"), &policy).is_err());
    assert!(analyse_branches(&repo.0, &policy).unwrap().is_empty());
    repo.commit(1_700_000_000, 1_700_000_000);
    repo.git(&["branch", "topic"]);
    repo.git(&["checkout", "--detach", "-q"]);
    let analyses = analyse_branches(&repo.0, &policy).unwrap();
    assert_eq!(analyses.len(), 2);
    assert!(analyses.iter().all(|item| !item.branch.is_current));
    assert_eq!(branch(&analyses, "topic").merge_state, MergeState::Merged);
}

#[test]
fn failed_ancestry_query_is_reported() {
    let repo = Repo::new();
    let base = repo.commit(1_700_000_000, 1_700_000_000);
    repo.git(&["checkout", "-qb", "topic"]);
    repo.commit(1_700_000_001, 1_700_000_001);
    repo.git(&["checkout", "-q", "main"]);
    repo.commit(1_700_000_002, 1_700_000_002);
    let object = Path::new(&repo.0).join(".git/objects").join(&base[..2]).join(&base[2..]);
    fs::remove_file(object).unwrap();

    assert!(analyse_branches(&repo.0, &policy(&["main"], &[], 1_700_000_010, 1)).is_err());
}

#[test]
fn shallow_negative_ancestry_is_unknown() {
    let repo = Repo::new();
    let base = repo.commit(1_700_000_000, 1_700_000_000);
    repo.git(&["checkout", "-qb", "topic"]);
    let tip = repo.commit(1_700_000_001, 1_700_000_001);
    repo.git(&["checkout", "-q", "main"]);
    repo.commit(1_700_000_002, 1_700_000_002);
    fs::write(repo.0.join(".git/shallow"), format!("{tip}\n")).unwrap();
    let analyses = analyse_branches(&repo.0, &policy(&["main"], &[], 1_700_000_010, 1)).unwrap();
    assert_eq!(branch(&analyses, "topic").merge_state, MergeState::Unknown);
    assert_ne!(tip, base);
}
