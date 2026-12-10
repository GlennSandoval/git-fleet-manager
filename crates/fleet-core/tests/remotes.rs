use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn lists_remotes_and_effective_fetch_urls() {
    let root = std::env::temp_dir().join(format!("fleet-remotes-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    assert!(fleet_core::remotes(&root).unwrap().is_empty());
    git(&root, &["remote", "add", "origin", "example:team/project"]);
    git(&root, &["config", "url.https://example.test/.insteadOf", "example:"]);
    git(&root, &["remote", "add", "backup", "/tmp/local repository"]);
    assert_eq!(fleet_core::remotes(&root).unwrap(), vec![
        fleet_core::Remote { name: "backup".into(), fetch_url: "/tmp/local repository".into() },
        fleet_core::Remote { name: "origin".into(), fetch_url: "https://example.test/team/project".into() },
    ]);
    assert!(fleet_core::remotes(root.join("missing")).is_err());
    fs::remove_dir_all(root).unwrap();
}
