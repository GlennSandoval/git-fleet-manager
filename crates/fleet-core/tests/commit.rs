use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn reads_head_commit_and_reports_unborn_head() {
    let root = std::env::temp_dir().join(format!("fleet-commit-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    assert!(fleet_core::head_commit(&root).is_err());
    assert!(fleet_core::recent_commits(&root, 1).is_err());
    assert!(fleet_core::recent_commits(&root, 0).unwrap().is_empty());
    git(&root, &["config", "user.name", "Fleet Author"]);
    git(&root, &["config", "user.email", "fleet@example.com"]);
    git(&root, &["commit", "--allow-empty", "-qm", "first subject"]);
    let commit = fleet_core::head_commit(&root).unwrap();
    assert_eq!(commit.id, git(&root, &["rev-parse", "HEAD"]));
    assert_eq!(commit.author_time.to_string(), git(&root, &["show", "-s", "--format=%at", "HEAD"]));
    assert_eq!(commit.author_name, "Fleet Author");
    assert_eq!(commit.author_email, "fleet@example.com");
    assert_eq!(commit.subject, "first subject");
    git(&root, &["commit", "--allow-empty", "-qm", "second subject"]);
    let recent = fleet_core::recent_commits(&root, 10).unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].subject, "second subject");
    assert_eq!(recent[1], commit);
    assert_eq!(fleet_core::recent_commits(&root, 1).unwrap(), vec![recent[0].clone()]);
    git(&root, &["checkout", "--detach", "-q"]);
    assert_eq!(fleet_core::head_commit(&root).unwrap(), recent[0]);
    assert!(fleet_core::head_commit(root.join("missing")).is_err());
    fs::remove_dir_all(root).unwrap();
}
