use std::{path::PathBuf, sync::mpsc::{self, Receiver, TryRecvError}};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use fleet_actions::{self as actions, staging, workflows::{self, Workflow}, Action, ActionOutput, ActionPolicy};
use fleet_core::DiffKind;

use crate::config;

const MENU: [&str; 12] = ["Pull (fast-forward only)", "Delete local branch", "Preview clean (no deletion)", "Stage file", "Unstage file", "Stage selected hunks/lines", "Unstage selected hunks/lines", "Commit index", "Checkout local branch", "Stash push", "Stash apply", "Push HEAD"];

#[derive(Clone, Copy)]
enum FileOp { Stage, Unstage, StageChanges, UnstageChanges }
impl FileOp {
    fn is_unstage(self) -> bool { matches!(self, Self::Unstage | Self::UnstageChanges) }
    fn selected(self) -> bool { matches!(self, Self::StageChanges | Self::UnstageChanges) }
}

enum Pending {
    Basic(Action),
    Workflow(Workflow),
    File(FileOp, PathBuf),
    Changes(staging::Preview, Vec<staging::Selection>),
}

enum State {
    Menu { cursor: usize },
    Input { operation: usize, field: usize, values: Vec<String>, input: String },
    Files { op: FileOp, paths: Vec<PathBuf>, cursor: usize },
    Changes { op: FileOp, path: PathBuf, preview: staging::Preview, rows: Vec<(usize, Option<usize>)>, selected: Vec<Vec<bool>>, cursor: usize, patch: bool, scroll: u16 },
    Confirm { description: String, pending: Pending, scroll: u16 },
    Running(Receiver<String>),
    Result { text: String, scroll: u16 },
}

pub struct ActionUi { repo: PathBuf, state: State }

impl ActionUi {
    pub fn new(repo: PathBuf) -> Self { Self { repo, state: State::Menu { cursor: 0 } } }
    fn result(&mut self, text: impl Into<String>) { self.state = State::Result { text: text.into(), scroll: 0 }; }
    fn confirm(&mut self, description: String, pending: Pending) { self.state = State::Confirm { description, pending, scroll: 0 }; }
    fn begin(&mut self, choice: usize) {
        match choice {
            0 => self.confirm("Pull current branch from its upstream, fast-forward only. Network, hooks and helpers may run.".into(), Pending::Basic(Action::Pull)),
            2 => self.confirm("List untracked, non-ignored files. No files will be deleted.".into(), Pending::Basic(Action::CleanPreview)),
            3..=6 => {
                let op = match choice { 3 => FileOp::Stage, 4 => FileOp::Unstage, 5 => FileOp::StageChanges, _ => FileOp::UnstageChanges };
                match fleet_core::status(&self.repo) {
                    Ok(status) => {
                        let mut paths = if op.is_unstage() { status.staged } else { status.unstaged };
                        if !op.is_unstage() && !op.selected() { paths.extend(status.untracked); }
                        paths.sort(); paths.dedup();
                        if paths.is_empty() { self.result("No eligible files. Untracked files must be staged as whole files."); }
                        else { self.state = State::Files { op, paths, cursor: 0 }; }
                    }
                    Err(error) => self.result(format!("Status failed: {error}")),
                }
            }
            _ => self.state = State::Input { operation: choice, field: 0, values: Vec::new(), input: String::new() },
        }
    }
    fn submit_input(&mut self, operation: usize, mut values: Vec<String>, input: String) {
        values.push(input);
        let count = if matches!(operation, 9 | 11) { 2 } else { 1 };
        if values.len() < count {
            self.state = State::Input { operation, field: values.len(), values, input: String::new() };
            return;
        }
        let first = values.remove(0);
        match operation {
            1 => match config::protected_branches() {
                Ok(policy) if policy.iter().any(|branch| branch == &first) => self.result(format!("Branch {first:?} is protected; deletion refused.")),
                Ok(_) => self.confirm(format!("Delete local branch {first:?} only if safely merged. This removes the branch reference."), Pending::Basic(Action::DeleteBranch(first))),
                Err(error) => self.result(format!("Branch deletion disabled: {error}")),
            },
            7 => self.confirm(format!("Commit the current index with message {first:?}. Hooks may run."), Pending::Workflow(Workflow::Commit { message: first })),
            8 => self.confirm(format!("Switch to existing local branch {first:?}; the working tree and index may change."), Pending::Workflow(Workflow::Checkout { branch: first })),
            9 => {
                let answer = values.remove(0);
                if !matches!(answer.as_str(), "y" | "Y" | "n" | "N") { self.result("Enter y or n for including untracked files."); return; }
                let include_untracked = answer.eq_ignore_ascii_case("y");
                self.confirm(format!("Stash tracked changes{} (removing them from the working tree); message {first:?}.", if include_untracked { " and untracked files" } else { "" }), Pending::Workflow(Workflow::StashPush { message: if first.is_empty() { None } else { Some(first) }, include_untracked }));
            }
            10 => self.confirm(format!("Apply stash object {first:?} without dropping it. Conflicts may modify the index and working tree."), Pending::Workflow(Workflow::StashApply { object_id: first })),
            11 => { let branch = values.remove(0); self.confirm(format!("Push HEAD to branch {branch:?} on {first:?} without force. Network and helpers may run."), Pending::Workflow(Workflow::Push { remote: first, branch })); }
            _ => unreachable!(),
        }
    }
    fn choose_file(&mut self, op: FileOp, path: PathBuf) {
        if op.selected() {
            match staging::preview(&self.repo, &path, if op.is_unstage() { DiffKind::Staged } else { DiffKind::Unstaged }) {
                Ok(preview) => {
                    let rows = preview.hunks().iter().enumerate().flat_map(|(h, hunk)| std::iter::once((h, None)).chain((0..hunk.lines.len()).map(move |l| (h, Some(l))))).collect();
                    let selected = preview.hunks().iter().map(|h| vec![false; h.lines.len()]).collect();
                    self.state = State::Changes { op, path, preview, rows, selected, cursor: 0, patch: false, scroll: 0 };
                }
                Err(error) => self.result(format!("Preview failed for {}: {error}", path.display())),
            }
        } else {
            self.confirm(format!("{} whole file {} {} the index. The working tree is not changed.", if op.is_unstage() { "Unstage" } else { "Stage" }, path.display(), if op.is_unstage() { "from" } else { "in" }), Pending::File(op, path));
        }
    }
    fn execute(&mut self, pending: Pending) {
        let repo = self.repo.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let text = match pending {
                Pending::Basic(action) => {
                    let policy = if matches!(&action, Action::DeleteBranch(_)) { config::protected_branches().map(|protected_branches| ActionPolicy { protected_branches }) } else { Ok(ActionPolicy::default()) };
                    match policy {
                        Err(error) => format!("Branch deletion disabled: {error}"),
                        Ok(policy) => match actions::execute(std::slice::from_ref(&repo), &action, &policy, true).remove(0).outcome {
                            Ok(ActionOutput::CleanPreview(paths)) => if paths.is_empty() { "Clean preview: no untracked files.".into() } else { format!("Clean preview (nothing deleted):\n{}", paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n")) },
                            Ok(output) => format!("Succeeded: {output:?}"),
                            Err(error) => format!("Failed: {error:?}"),
                        }
                    }
                }
                Pending::Workflow(workflow) => match workflows::execute(&repo, &workflow, true) { Ok(()) => "Succeeded.".into(), Err(error) => format!("Failed (repository or remote may have changed): {error:?}") },
                Pending::File(op, path) => match if op.is_unstage() { staging::unstage_file(&repo, &path, true) } else { staging::stage_file(&repo, &path, true) } { Ok(()) => "Succeeded.".into(), Err(error) => format!("Failed: {error}") },
                Pending::Changes(preview, selection) => match staging::apply(&preview, &selection, true) { Ok(()) => "Succeeded.".into(), Err(error) => format!("Failed: {error}") },
            };
            let _ = tx.send(text);
        });
        self.state = State::Running(rx);
    }
    /// Returns true when the dialog should close. Refresh is requested when execution finishes.
    pub fn handle(&mut self, key: KeyEvent) -> bool {
        let state = std::mem::replace(&mut self.state, State::Menu { cursor: 0 });
        match state {
            State::Menu { mut cursor } => match key.code {
                KeyCode::Esc => return true,
                KeyCode::Up => { cursor = cursor.saturating_sub(1); self.state = State::Menu { cursor }; }
                KeyCode::Down => { cursor = (cursor + 1).min(MENU.len()-1); self.state = State::Menu { cursor }; }
                KeyCode::Enter => self.begin(cursor),
                _ => self.state = State::Menu { cursor },
            },
            State::Input { operation, field, mut values, mut input } => match key.code {
                KeyCode::Esc => {},
                KeyCode::Enter => self.submit_input(operation, std::mem::take(&mut values), input),
                KeyCode::Backspace => { input.pop(); self.state = State::Input { operation, field, values, input }; }
                KeyCode::Char(c) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => { input.push(c); self.state = State::Input { operation, field, values, input }; }
                _ => self.state = State::Input { operation, field, values, input },
            },
            State::Files { op, paths, mut cursor } => match key.code {
                KeyCode::Esc => {},
                KeyCode::Up => { cursor = cursor.saturating_sub(1); self.state = State::Files { op, paths, cursor }; }
                KeyCode::Down => { cursor = (cursor + 1).min(paths.len()-1); self.state = State::Files { op, paths, cursor }; }
                KeyCode::Enter => self.choose_file(op, paths[cursor].clone()),
                _ => self.state = State::Files { op, paths, cursor },
            },
            State::Changes { op, path, preview, rows, mut selected, mut cursor, mut patch, mut scroll } => {
                match key.code {
                    KeyCode::Esc => return false,
                    KeyCode::Char('p') => { patch = !patch; scroll = 0; }
                    KeyCode::Up if patch => scroll = scroll.saturating_sub(1),
                    KeyCode::Down if patch => scroll = scroll.saturating_add(1),
                    KeyCode::Up => cursor = cursor.saturating_sub(1),
                    KeyCode::Down => cursor = (cursor + 1).min(rows.len()-1),
                    KeyCode::Char(' ') if !patch => {
                        let (h, line) = rows[cursor];
                        if let Some(line) = line { selected[h][line] = !selected[h][line]; }
                        else { let value = !selected[h].iter().all(|v| *v); selected[h].fill(value); }
                    }
                    KeyCode::Enter if !patch => {
                        let selection: Vec<_> = selected.iter().enumerate().flat_map(|(h, lines)| lines.iter().enumerate().filter_map(move |(l, yes)| yes.then_some(staging::Selection::Line { hunk: h, line: l }))).collect();
                        if selection.is_empty() { self.result("No changes selected."); }
                        else {
                            let indices = selected.iter().enumerate().flat_map(|(h, lines)| lines.iter().enumerate().filter_map(move |(l, yes)| yes.then(|| format!("{}.{}", h + 1, l + 1)))).collect::<Vec<_>>().join(", ");
                            self.confirm(format!("{} {} selected changed lines ({indices}) {} {} the index. The working tree is not changed.", if op.is_unstage() { "Unstage" } else { "Stage" }, selection.len(), path.display(), if op.is_unstage() { "from" } else { "in" }), Pending::Changes(preview, selection));
                        }
                        return false;
                    }
                    _ => {}
                }
                self.state = State::Changes { op, path, preview, rows, selected, cursor, patch, scroll };
            }
            State::Confirm { description, pending, mut scroll } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => self.execute(pending),
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {},
                KeyCode::Up => { scroll = scroll.saturating_sub(1); self.state = State::Confirm { description, pending, scroll }; }
                KeyCode::Down => { scroll = scroll.saturating_add(1); self.state = State::Confirm { description, pending, scroll }; }
                _ => self.state = State::Confirm { description, pending, scroll },
            },
            State::Running(rx) => self.state = State::Running(rx),
            State::Result { text, mut scroll } => match key.code {
                KeyCode::Esc | KeyCode::Enter => {},
                KeyCode::Up => { scroll = scroll.saturating_sub(1); self.state = State::Result { text, scroll }; }
                KeyCode::Down => { scroll = scroll.saturating_add(1); self.state = State::Result { text, scroll }; }
                _ => self.state = State::Result { text, scroll },
            },
        }
        false
    }
    pub fn poll(&mut self) -> bool {
        let result = match &self.state { State::Running(rx) => rx.try_recv(), _ => return false };
        match result {
            Ok(text) => { self.result(text); true }
            Err(TryRecvError::Disconnected) => { self.result("Action worker failed; repository or remote may have changed."); true }
            Err(TryRecvError::Empty) => false,
        }
    }
    pub fn text(&self) -> String {
        let header = format!("Actions for repository: {}\n", self.repo.display());
        let body = match &self.state {
            State::Menu { cursor } => format!("Up/Down: choose  Enter: select  Esc: close\n{}", MENU.iter().enumerate().map(|(i, s)| format!("{} {s}", if i == *cursor { ">" } else { " " })).collect::<Vec<_>>().join("\n")),
            State::Input { operation, field, input, .. } => format!("{}\n{}\n{input}_\nEnter: next  Esc: cancel", MENU[*operation], match (*operation, *field) { (1, _) => "Local branch to delete:", (7, _) => "Commit message:", (8, _) => "Existing local branch:", (9, 0) => "Stash message (optional):", (9, _) => "Include untracked files? y/n:", (10, _) => "Full stash object ID:", (11, 0) => "Remote name or URL:", (11, _) => "Destination branch:", _ => "" }),
            State::Files { paths, cursor, .. } => format!("Choose file: Up/Down, Enter; Esc: cancel\n{}", paths.iter().enumerate().map(|(i, path)| format!("{} {}", if i == *cursor { ">" } else { " " }, path.display())).collect::<Vec<_>>().join("\n")),
            State::Changes { path, preview, rows, selected, cursor, patch, .. } => if *patch { format!("Patch for {} (Up/Down scroll, p: selections, Esc: cancel)\n{}", path.display(), String::from_utf8_lossy(preview.patch())) } else {
                format!("File: {}  Space: toggle hunk/line  Enter: continue  p: patch  Esc: cancel\n{}", path.display(), rows.iter().enumerate().map(|(i, (h, line))| {
                    let (mark, label) = if let Some(line) = line { let change = &preview.hunks()[*h].lines[*line]; (selected[*h][*line], format!("  {}.{} {}{}{}", h + 1, line + 1, if change.addition { "+" } else { "-" }, String::from_utf8_lossy(&change.content), if change.has_newline { "" } else { " [no newline]" })) } else { (selected[*h].iter().all(|v| *v), format!("Hunk {}", h + 1)) };
                    format!("{} [{}] {label}", if i == *cursor { ">" } else { " " }, if mark { "x" } else { " " })
                }).collect::<Vec<_>>().join("\n"))
            },
            State::Confirm { description, .. } => format!("CONFIRM (Up/Down: scroll, Y: confirm, N/Esc: cancel)\n{description}\nTarget: {}", self.repo.display()),
            State::Running(_) => "Running action...".into(),
            State::Result { text, .. } => format!("{text}\n\nUp/Down: scroll  Enter/Esc: menu"),
        };
        format!("{header}{body}")
    }
    pub fn scroll(&self, height: u16) -> u16 {
        let visible = height.saturating_sub(2) as usize;
        match &self.state {
            State::Menu { cursor } | State::Files { cursor, .. } | State::Changes { cursor, patch: false, .. } => (cursor + 3).saturating_sub(visible).min(u16::MAX as usize) as u16,
            State::Changes { scroll, patch: true, .. } | State::Confirm { scroll, .. } | State::Result { scroll, .. } => *scroll,
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path, process::Command, sync::atomic::{AtomicUsize, Ordering}, time::Duration};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    struct Repo(PathBuf);
    impl Repo {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("lazyfleet-action-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();
            git(&path, &["init", "-q"]);
            git(&path, &["config", "user.name", "Test"]);
            git(&path, &["config", "user.email", "test@example.com"]);
            git(&path, &["config", "commit.gpgsign", "false"]);
            Self(path)
        }
    }
    impl Drop for Repo { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    fn git(repo: &Path, args: &[&str]) -> Vec<u8> {
        let output = Command::new("git").arg("-C").arg(repo).args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
            .env("GIT_TERMINAL_PROMPT", "0").output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        output.stdout
    }
    fn key(ui: &mut ActionUi, code: KeyCode) { ui.handle(KeyEvent::new(code, KeyModifiers::NONE)); }
    fn choose(ui: &mut ActionUi, index: usize) {
        for _ in 0..index { key(ui, KeyCode::Down); }
        key(ui, KeyCode::Enter);
    }
    fn finish(ui: &mut ActionUi) {
        let State::Running(receiver) = &ui.state else { panic!("action did not start") };
        let text = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(text.contains("Succeeded"), "{text}");
    }

    #[test]
    fn confirmation_cancel_and_selected_hunk_stage_and_unstage() {
        let repo = Repo::new();
        fs::write(repo.0.join("file"), "a\nb\nc\n").unwrap();
        git(&repo.0, &["add", "file"]);
        git(&repo.0, &["commit", "-qm", "base"]);
        fs::write(repo.0.join("file"), "a\nB\nc\n").unwrap();
        let mut ui = ActionUi::new(repo.0.clone());
        choose(&mut ui, 5);
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Char(' '));
        key(&mut ui, KeyCode::Enter);
        assert!(ui.text().contains("Stage 2 selected changed lines (1.1, 1.2) file"));
        key(&mut ui, KeyCode::Esc);
        assert!(git(&repo.0, &["diff", "--cached"]).is_empty());
        choose(&mut ui, 5);
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Char(' '));
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Char('y'));
        finish(&mut ui);
        assert_eq!(git(&repo.0, &["show", ":file"]), b"a\nB\nc\n");
        let mut ui = ActionUi::new(repo.0.clone());
        choose(&mut ui, 6);
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Char(' '));
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Char('y'));
        finish(&mut ui);
        assert_eq!(git(&repo.0, &["show", ":file"]), b"a\nb\nc\n");
        assert_eq!(fs::read(repo.0.join("file")).unwrap(), b"a\nB\nc\n");
        let mut ui = ActionUi::new(repo.0.clone());
        choose(&mut ui, 5);
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Down);
        key(&mut ui, KeyCode::Down);
        key(&mut ui, KeyCode::Char(' '));
        key(&mut ui, KeyCode::Enter);
        assert!(ui.text().contains("(1.2)"));
        key(&mut ui, KeyCode::Char('y'));
        finish(&mut ui);
        assert_eq!(git(&repo.0, &["show", ":file"]), b"a\nb\nB\nc\n");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn native_file_selection_and_repository_isolation() {
        use std::os::unix::ffi::OsStringExt;
        let first = Repo::new();
        let second = Repo::new();
        let name = std::ffi::OsString::from_vec(b"bad-\xff".to_vec());
        fs::write(first.0.join(&name), b"first").unwrap();
        fs::write(second.0.join(&name), b"second").unwrap();
        let mut ui = ActionUi::new(first.0.clone());
        choose(&mut ui, 3);
        key(&mut ui, KeyCode::Enter);
        assert!(ui.text().contains("CONFIRM"));
        key(&mut ui, KeyCode::Char('y'));
        finish(&mut ui);
        assert_eq!(git(&first.0, &["ls-files", "-z"]), b"bad-\xff\0");
        assert!(git(&second.0, &["ls-files", "-z"]).is_empty());
    }
}
