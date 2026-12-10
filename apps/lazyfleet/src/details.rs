use std::path::Path;

use fleet_core::{self as core, DiffKind, Head};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum Section {
    Status,
    Staged,
    Unstaged,
    Branches,
    History,
    Stashes,
    Remotes,
    Tags,
    Worktrees,
}

#[derive(Debug)]
pub struct Details {
    pub sections: Vec<(Section, Result<String, String>)>,
}

pub fn load(path: &Path) -> Details {
    Details {
        sections: vec![
            (Section::Status, status(path)),
            (Section::Staged, patch(path, DiffKind::Staged)),
            (Section::Unstaged, patch(path, DiffKind::Unstaged)),
            (Section::Branches, branches(path)),
            (Section::History, history(path)),
            (Section::Stashes, core::stashes(path).map(|items| list(items.into_iter().map(|s| format!("{}: {}", s.selector, s.message)), "No stashes.")).map_err(|e| e.to_string())),
            (Section::Remotes, core::remotes(path).map(|items| list(items.into_iter().map(|r| format!("{}  {}", r.name, r.fetch_url)), "No remotes.")).map_err(|e| e.to_string())),
            (Section::Tags, core::tags(path).map(|items| list(items.into_iter().map(|t| format!("{}  {}", t.name, t.target_id.unwrap_or(t.object_id))), "No tags.")).map_err(|e| e.to_string())),
            (Section::Worktrees, core::worktrees(path).map(|items| list(items.into_iter().map(|w| {
                let state = if w.bare { "bare".to_owned() } else if w.detached { format!("detached at {}", w.head.as_deref().unwrap_or("unknown")) } else if let Some(branch) = w.branch { format!("branch {}", branch.strip_prefix("refs/heads/").unwrap_or(&branch)) } else { "no branch".to_owned() };
                format!("{}  ({state})", w.path.display())
            }), "No worktrees.")).map_err(|e| e.to_string())),
        ],
    }
}

fn list(lines: impl Iterator<Item = String>, empty: &str) -> String {
    let text = lines.collect::<Vec<_>>().join("\n");
    if text.is_empty() { empty.to_owned() } else { text }
}

fn status(path: &Path) -> Result<String, String> {
    let head = core::head(path).map_err(|e| e.to_string())?;
    let status = core::status(path).map_err(|e| e.to_string())?;
    let mut text = match head {
        Head::Branch(name) => format!("Branch: {name}"),
        Head::Detached(id) => format!("Detached HEAD: {id}"),
    };
    if status.is_clean() {
        text.push_str("\nWorking tree clean.");
    } else {
        for (label, paths) in [("Staged", status.staged), ("Unstaged", status.unstaged), ("Untracked", status.untracked)] {
            for path in paths {
                text.push_str(&format!("\n{label}: {}", path.display()));
            }
        }
    }
    Ok(text)
}

fn patch(path: &Path, kind: DiffKind) -> Result<String, String> {
    core::diff(path, kind).map(|bytes| {
        if bytes.is_empty() {
            match kind {
                DiffKind::Staged => "No staged changes.",
                DiffKind::Unstaged => "No unstaged tracked changes.",
            }.to_owned()
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        }
    }).map_err(|e| e.to_string())
}

fn branches(path: &Path) -> Result<String, String> {
    core::branches(path).map(|items| list(items.into_iter().map(|b| {
        format!("{} {}  {}", if b.is_current { "*" } else { " " }, b.name, b.tip)
    }), "No local branches (HEAD may be unborn).")).map_err(|e| e.to_string())
}

fn history(path: &Path) -> Result<String, String> {
    // An unborn branch has no ref, so Git log otherwise reports an error.
    if let Head::Branch(name) = core::head(path).map_err(|e| e.to_string())? {
        let branches = core::branches(path).map_err(|e| e.to_string())?;
        if !branches.iter().any(|branch| branch.name == name) {
            return Ok("No commits yet (unborn HEAD).".to_owned());
        }
    }
    core::recent_commits(path, 100).map(|items| list(items.into_iter().map(|c| {
        format!("{}  {}  {} <{}>  ({} UTC seconds)", c.id, c.subject, c.author_name, c.author_email, c.author_time)
    }), "No commits.")).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Repo(PathBuf);

    impl Repo {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("lazyfleet-details-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir(&path).unwrap();
            let repo = Self(path);
            repo.git(&["init", "-q"]);
            repo.git(&["config", "user.name", "Test User"]);
            repo.git(&["config", "user.email", "test@example.com"]);
            repo
        }

        fn git(&self, args: &[&str]) {
            let output = Command::new("git").arg("-C").arg(&self.0).args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_TERMINAL_PROMPT", "0").output().unwrap();
            assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        }

        fn commit(&self) {
            std::fs::write(self.0.join("tracked"), "original\n").unwrap();
            self.git(&["add", "tracked"]);
            self.git(&["commit", "-qm", "initial commit"]);
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    fn section(details: &Details, target: Section) -> &Result<String, String> {
        &details.sections.iter().find(|(kind, _)| *kind == target).unwrap().1
    }

    #[test]
    fn unborn_repository_reports_empty_history_and_staged_changes() {
        let repo = Repo::new();
        std::fs::write(repo.0.join("new"), "hello\n").unwrap();
        repo.git(&["add", "new"]);
        let details = load(&repo.0);
        assert_eq!(details.sections.len(), 9);
        assert!(section(&details, Section::History).as_ref().unwrap().contains("unborn"));
        assert!(section(&details, Section::Status).as_ref().unwrap().contains("Staged: new"));
        assert!(section(&details, Section::Staged).as_ref().unwrap().contains("+hello"));
        assert!(section(&details, Section::Unstaged).as_ref().unwrap().contains("No unstaged"));
        assert!(section(&details, Section::Stashes).as_ref().unwrap().contains("No stashes"));
    }

    #[test]
    fn a_failed_remote_query_does_not_hide_other_sections() {
        let repo = Repo::new();
        repo.commit();
        use std::io::Write;
        let mut config = std::fs::OpenOptions::new().append(true).open(repo.0.join(".git/config")).unwrap();
        config.write_all(b"\n[remote \"broken\"]\n\turl = invalid-\xff\n").unwrap();
        let details = load(&repo.0);
        assert!(section(&details, Section::Remotes).is_err());
        assert!(section(&details, Section::History).as_ref().unwrap().contains("initial commit"));
        assert!(section(&details, Section::Status).as_ref().unwrap().contains("Working tree clean"));
    }

    #[test]
    fn displays_repository_data_and_detached_head() {
        let repo = Repo::new();
        repo.commit();
        repo.git(&["tag", "v1"]);
        repo.git(&["remote", "add", "origin", "https://example.com/repo.git"]);
        repo.git(&["checkout", "--detach", "-q"]);
        std::fs::write(repo.0.join("tracked"), "changed\n").unwrap();
        std::fs::write(repo.0.join("untracked"), "new\n").unwrap();
        let details = load(&repo.0);
        assert!(section(&details, Section::Status).as_ref().unwrap().contains("Detached HEAD"));
        assert!(section(&details, Section::Status).as_ref().unwrap().contains("Untracked: untracked"));
        assert!(section(&details, Section::Unstaged).as_ref().unwrap().contains("+changed"));
        assert!(section(&details, Section::History).as_ref().unwrap().contains("initial commit"));
        assert!(section(&details, Section::Tags).as_ref().unwrap().contains("v1"));
        assert!(section(&details, Section::Remotes).as_ref().unwrap().contains("origin  https://example.com/repo.git"));
        assert!(section(&details, Section::Worktrees).as_ref().unwrap().contains("detached"));
        repo.git(&["stash", "push", "-qm", "save changes"]);
        assert!(section(&load(&repo.0), Section::Stashes).as_ref().unwrap().contains("save changes"));
    }

    #[test]
    fn invalid_repository_reports_section_errors() {
        let repo = Repo::new();
        let details = load(&repo.0.join("missing"));
        assert!(details.sections.iter().all(|(_, result)| result.is_err()));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn non_utf8_paths_are_displayed_without_failing() {
        use std::os::unix::ffi::OsStringExt;
        let repo = Repo::new();
        let name = std::ffi::OsString::from_vec(b"bad-\xff".to_vec());
        std::fs::write(repo.0.join(name), "content").unwrap();
        let details = load(&repo.0);
        assert!(section(&details, Section::Status).as_ref().unwrap().contains("Untracked: bad-"));
    }
}
