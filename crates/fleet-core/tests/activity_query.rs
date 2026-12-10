use std::{
    fs,
    io::ErrorKind,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

use fleet_core::{query_activity, ActivityQuery};

static NEXT_REPO: AtomicUsize = AtomicUsize::new(0);
const BASE: i64 = 1_700_000_000;

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "fleet-activity-query-{}-{}",
            std::process::id(),
            NEXT_REPO.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        let repo = Self(path);
        repo.git(&["init", "-q"]);
        repo.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git").arg("-C").arg(&self.0).args(args).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, parents: &[&str], email: &str, author_time: i64, committer_time: i64, subject: &str) -> String {
        let tree = self.git(&["write-tree"]);
        let mut command = Command::new("git");
        command.arg("-C").arg(&self.0).args(["commit-tree", &tree, "-m", subject]);
        for parent in parents {
            command.args(["-p", parent]);
        }
        let output = command
            .env("GIT_AUTHOR_NAME", "Test Author")
            .env("GIT_AUTHOR_EMAIL", email)
            .env("GIT_AUTHOR_DATE", format!("{author_time} +0000"))
            .env("GIT_COMMITTER_NAME", "Test Committer")
            .env("GIT_COMMITTER_EMAIL", "committer@example.com")
            .env("GIT_COMMITTER_DATE", format!("{committer_time} +0000"))
            .output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn set_ref(&self, name: &str, id: &str) {
        self.git(&["update-ref", name, id]);
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn query(author_email: Option<&str>, since: Option<i64>, until: Option<i64>) -> ActivityQuery {
    ActivityQuery { author_email: author_email.map(str::to_owned), since, until }
}

#[test]
fn matches_raw_author_email_as_a_case_sensitive_literal() {
    let repo = Repo::new();
    let first = repo.commit(&[], "dev+tag[1].*@example.com", BASE, BASE, "literal");
    let second = repo.commit(&[&first], "dev+tag1X@example.com", BASE + 1, BASE + 1, "similar");
    let third = repo.commit(&[&second], "DEV+tag[1].*@example.com", BASE + 2, BASE + 2, "case");
    repo.set_ref("refs/heads/main", &third);

    let result = query_activity(&repo.0, &query(Some("dev+tag[1].*@example.com"), None, None)).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].commit.id, first);
    assert_eq!(result[0].commit.author_email, "dev+tag[1].*@example.com");
    assert_eq!(result[0].commit.author_name, "Test Author");
    assert_eq!(result[0].commit.subject, "literal");
    assert!(query_activity(&repo.0, &query(Some("Dev+tag[1].*@example.com"), None, None)).unwrap().is_empty());
}

#[test]
fn filters_on_committer_time_with_half_open_bounds_without_pruning_history() {
    let repo = Repo::new();
    let inside = repo.commit(&[], "a@example.com", BASE - 500, BASE + 10, "inside");
    let before = repo.commit(&[&inside], "a@example.com", BASE + 10, BASE - 100, "before");
    let upper = repo.commit(&[&before], "a@example.com", BASE + 10, BASE + 20, "upper");
    let lower = repo.commit(&[&upper], "a@example.com", BASE + 500, BASE, "lower");
    repo.set_ref("refs/heads/main", &lower);

    let result = query_activity(&repo.0, &query(None, Some(BASE), Some(BASE + 20))).unwrap();
    let ids: Vec<_> = result.iter().map(|item| item.commit.id.as_str()).collect();
    assert_eq!(ids, [lower.as_str(), inside.as_str()]);
    assert_eq!(result[0].committer_time, BASE);
    assert_eq!(result[0].commit.author_time, BASE + 500);
    assert_eq!(result[1].committer_time, BASE + 10);
    assert_eq!(result[1].commit.author_time, BASE - 500);
    assert!(query_activity(&repo.0, &query(None, Some(BASE), Some(BASE))).unwrap().is_empty());
    assert_eq!(query_activity(&repo.0, &query(None, None, Some(BASE))).unwrap().len(), 1);
    assert_eq!(query_activity(&repo.0, &query(None, Some(BASE + 20), None)).unwrap()[0].commit.id, upper);
}

#[test]
fn traverses_all_refs_in_git_order_and_excludes_merges() {
    let repo = Repo::new();
    let root = repo.commit(&[], "a@example.com", BASE, BASE, "root");
    let main = repo.commit(&[&root], "a@example.com", BASE + 1, BASE + 1, "main");
    let side = repo.commit(&[&root], "b@example.com", BASE + 2, BASE + 2, "side");
    let merge = repo.commit(&[&main, &side], "a@example.com", BASE + 3, BASE + 3, "merge");
    let other = repo.commit(&[], "b@example.com", BASE + 4, BASE + 4, "other ref");
    repo.set_ref("refs/heads/main", &merge);
    repo.set_ref("refs/tags/other", &other);

    let expected = repo.git(&["rev-list", "--all", "--no-merges"]);
    let result = query_activity(&repo.0, &query(None, None, None)).unwrap();
    let ids: Vec<_> = result.iter().map(|item| item.commit.id.as_str()).collect();
    assert_eq!(ids, expected.lines().collect::<Vec<_>>());
    for id in [&root, &main, &side, &other] {
        assert!(ids.contains(&id.as_str()));
    }
    assert!(!ids.contains(&merge.as_str()));
    let b = query_activity(&repo.0, &query(Some("b@example.com"), None, None)).unwrap();
    assert_eq!(b.len(), 2);
    assert!(b.iter().any(|item| item.commit.id == other));
    assert!(b.iter().any(|item| item.commit.id == side));
}

#[test]
fn handles_unborn_empty_matches_invalid_ranges_and_missing_repositories() {
    let repo = Repo::new();
    assert!(query_activity(&repo.0, &query(None, None, None)).unwrap().is_empty());
    assert_eq!(query_activity(&repo.0, &query(None, Some(BASE + 1), Some(BASE))).unwrap_err().kind(), ErrorKind::InvalidInput);
    assert!(query_activity(repo.0.join("missing"), &query(None, None, None)).is_err());

    let commit = repo.commit(&[], "a@example.com", BASE, BASE, "only");
    repo.set_ref("refs/heads/main", &commit);
    assert!(query_activity(&repo.0, &query(Some("missing@example.com"), None, None)).unwrap().is_empty());
}

#[test]
fn rejects_shallow_history() {
    let repo = Repo::new();
    let root = repo.commit(&[], "a@example.com", BASE, BASE, "root");
    let tip = repo.commit(&[&root], "a@example.com", BASE + 1, BASE + 1, "tip");
    repo.set_ref("refs/heads/main", &tip);
    repo.git(&["clone", "-q", "--depth", "1", "--no-local", ".", "shallow"]);
    assert!(query_activity(repo.0.join("shallow"), &query(None, None, None)).is_err());
}
