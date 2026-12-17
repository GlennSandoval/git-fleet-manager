use std::{fs, path::Path, process::Command, time::{SystemTime, UNIX_EPOCH}};
use fleet_core::{diff, DiffKind};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn separates_staged_and_unstaged_changes() {
    let root = std::env::temp_dir().join(format!("fleet-diff-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir_all(root.join("sub")).unwrap();
    git(&root, &["init", "-q"]);
    fs::write(root.join("file"), "staged content\n").unwrap();
    git(&root, &["add", "file"]);
    let staged = String::from_utf8(diff(root.join("sub"), DiffKind::Staged).unwrap()).unwrap();
    assert!(staged.contains("+staged content"));
    fs::write(root.join("file"), "unstaged content\n").unwrap();
    fs::write(root.join("untracked"), "invisible\n").unwrap();
    let unstaged = String::from_utf8(diff(root.join("sub"), DiffKind::Unstaged).unwrap()).unwrap();
    assert!(unstaged.contains("-staged content"));
    assert!(unstaged.contains("+unstaged content"));
    assert!(!unstaged.contains("invisible"));
    assert_eq!(String::from_utf8(diff(&root, DiffKind::Staged).unwrap()).unwrap(), staged);
    fs::write(root.join("glob*name"), "literal\n").unwrap();
    fs::write(root.join("globXname"), "other\n").unwrap();
    git(&root, &["add", "."]);
    let selected = String::from_utf8(fleet_core::diff_path(root.join("sub"), DiffKind::Staged, "glob*name").unwrap()).unwrap();
    assert!(selected.contains("+literal"));
    assert!(!selected.contains("+other"));
    assert!(fleet_core::diff_path(&root, DiffKind::Staged, "../file").is_err());
    assert!(fleet_core::diff_path(&root, DiffKind::Staged, "").is_err());
    assert!(diff(root.join("missing"), DiffKind::Unstaged).is_err());
     fs::write(root.join("sub/-"), "new line\n").unwrap();
     let before = fs::read(root.join(".git/index")).unwrap();
     let patch = fleet_core::diff_untracked_path(&root, "sub/-").unwrap();
     let patch = String::from_utf8(patch).unwrap();
     assert!(patch.contains("--- /dev/null") && patch.contains("+new line"), "{patch}");
     assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
     for invalid in ["sub", "../file", "/file", "missing"] {
         assert!(fleet_core::diff_untracked_path(&root, invalid).is_err());
     }
    fs::remove_dir_all(root).unwrap();
}
