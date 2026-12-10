use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use fleet_core::{Head, Upstream};

static NEXT_ROOT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "fleet-summaries-{}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
            NEXT_ROOT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }

    fn repository(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        git(&path, &["init", "-q"]);
        git(&path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(&path, &["config", "user.name", "Fleet Author"]);
        git(&path, &["config", "user.email", "fleet@example.com"]);
        path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(path).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn scan_collects_summary_and_represents_unborn_head_as_valid_absence() {
    let root = TempRoot::new();
    let repo = root.repository("committed");
    let unborn = root.repository("unborn");
    fs::write(repo.join("tracked"), "initial").unwrap();
    git(&repo, &["add", "tracked"]);
    git(&repo, &["commit", "-qm", "initial subject"]);
    let oid = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["branch", "base"]);
    git(&repo, &["branch", "--set-upstream-to=base"]);
    git(&repo, &["remote", "add", "origin", "https://example.test/project.git"]);
    fs::write(repo.join("tracked"), "stashed").unwrap();
    git(&repo, &["stash", "push", "-qm", "saved"]);
    fs::write(repo.join("tracked"), "staged").unwrap();
    git(&repo, &["add", "tracked"]);
    fs::write(repo.join("tracked"), "unstaged").unwrap();
    fs::write(repo.join("untracked"), "new").unwrap();

    let fleet = fleet_core::scan(&root.0, 1).unwrap();
    assert!(fleet.errors.is_empty(), "{:?}", fleet.errors);
    assert_eq!(fleet.repositories.len(), 2);
    let summary = fleet.repositories.iter().find(|item| item.path == repo).unwrap();
    assert_eq!(summary.head.as_ref().unwrap(), &Head::Branch("main".into()));
    let status = summary.status.as_ref().unwrap();
    assert_eq!(status.staged, [Path::new("tracked")]);
    assert_eq!(status.unstaged, [Path::new("tracked")]);
    assert_eq!(status.untracked, [Path::new("untracked")]);
    let commit = summary.latest_commit.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(commit.id, oid);
    assert_eq!(commit.subject, "initial subject");
    assert_eq!(commit.author_name, "Fleet Author");
    let activity = summary.activity.as_ref().unwrap();
    assert_eq!(activity.total_commits, 1);
    assert_eq!(activity.contributor_count, 1);
    assert_eq!(commit.author_email, "fleet@example.com");
    let branches = summary.branches.as_ref().unwrap();
    assert!(branches.iter().any(|branch| branch.name == "main" && branch.is_current && branch.tip == oid));
    assert!(branches.iter().any(|branch| branch.name == "base" && !branch.is_current && branch.tip == oid));
    let remotes = summary.remotes.as_ref().unwrap();
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "origin");
    assert_eq!(remotes[0].fetch_url, "https://example.test/project.git");
    assert_eq!(*summary.stash_count.as_ref().unwrap(), 1);
    assert_eq!(summary.upstream.as_ref().unwrap(), &Some(Upstream {
        reference: "refs/heads/base".into(), ahead: 0, behind: 0,
    }));

    let empty = fleet.repositories.iter().find(|item| item.path == unborn).unwrap();
    assert_eq!(empty.head.as_ref().unwrap(), &Head::Branch("main".into()));
    assert!(empty.status.as_ref().unwrap().is_clean());
    assert!(empty.latest_commit.as_ref().unwrap().is_none());
    assert!(empty.branches.as_ref().unwrap().is_empty());
    let activity = empty.activity.as_ref().unwrap();
    assert_eq!(activity.total_commits, 0);
    assert_eq!(activity.contributor_count, 0);
    assert!(activity.weekly_activity.iter().all(|bucket| bucket.commits == 0));
    assert!(empty.remotes.as_ref().unwrap().is_empty());
    assert_eq!(*empty.stash_count.as_ref().unwrap(), 0);
    assert!(empty.upstream.as_ref().unwrap().is_none());
}

#[test]
fn incomplete_scan_preserves_valid_fields_and_broken_candidate() {
    let root = TempRoot::new();
    let repo = root.repository("valid");
    git(&repo, &["commit", "--allow-empty", "-qm", "initial"]);
    git(&repo, &["branch", "base"]);
    git(&repo, &["branch", "--set-upstream-to=base"]);
    git(&repo, &["update-ref", "-d", "refs/heads/base"]);
    let broken = root.0.join("broken");
    fs::create_dir_all(broken.join(".git")).unwrap();

    let fleet = fleet_core::scan(&root.0, 1).unwrap();
    let summary = fleet.repositories.iter().find(|item| item.path == repo).unwrap();
    assert_eq!(summary.head.as_ref().unwrap(), &Head::Branch("main".into()));
    assert!(summary.status.as_ref().unwrap().is_clean());
    assert_eq!(summary.latest_commit.as_ref().unwrap().as_ref().unwrap().subject, "initial");
    assert!(summary.activity.is_ok());
    assert!(summary.branches.is_ok());
    assert!(summary.remotes.as_ref().unwrap().is_empty());
    assert_eq!(*summary.stash_count.as_ref().unwrap(), 0);
    assert!(summary.upstream.is_err(), "missing configured upstream must not become an absence");
    let failed = fleet.repositories.iter().find(|item| item.path == broken)
        .expect("broken candidate must retain its identity");
    assert!(failed.head.is_err());
    assert!(failed.status.is_err());
}
