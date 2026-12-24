use std::{num::NonZeroUsize, path::PathBuf, sync::mpsc::{self, Receiver, TryRecvError}, time::Duration};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use fleet_core::{DiscoveryOptions, Head, RepositoryId, RootConfig};
use fleet_watch::{Monitor, MonitorSnapshot};
use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};

use crate::{action_ui::ActionUi, config, details::{self, Details, Section}};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pane {
    #[default]
    Fleets,
    Repository,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field { Id, Directory, Depth, Exclusions }

struct Setup {
    field: Field,
    input: String,
    id: String,
    path: PathBuf,
    depth: usize,
    error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum EntryId {
    Repository(RepositoryId),
    Error(String),
    Watcher,
}

struct Entry {
    id: EntryId,
    label: String,
}

const SECTIONS: [Section; 9] = [
    Section::Status, Section::Staged, Section::Unstaged, Section::Branches,
    Section::History, Section::Stashes, Section::Remotes, Section::Tags, Section::Worktrees,
];

fn section_name(section: Section) -> &'static str {
    match section {
        Section::Status => "Status", Section::Staged => "Staged", Section::Unstaged => "Unstaged",
        Section::Branches => "Branches", Section::History => "History", Section::Stashes => "Stashes",
        Section::Remotes => "Remotes", Section::Tags => "Tags", Section::Worktrees => "Worktrees",
    }
}

enum DetailState {
    Loading(Receiver<Details>),
    Ready(Details),
    Failed,
}

impl Default for Setup {
    fn default() -> Self {
        Self { field: Field::Id, input: String::new(), id: String::new(), path: PathBuf::new(), depth: 0, error: None }
    }
}

pub struct App {
    focused: Pane,
    roots: Vec<RootConfig>,
    monitor: Option<Monitor>,
    snapshot: Option<MonitorSnapshot>,
    setup: Option<Setup>,
    message: Option<String>,
    load_failed: bool,
    selected: usize,
    detail_scroll: u16,
    detail_section: usize,
    detail_target: Option<(RepositoryId, PathBuf)>,
    detail_state: Option<DetailState>,
    search: String,
    searching: bool,
    action: Option<ActionUi>,
    help: bool,
}

impl Default for App {
    fn default() -> Self {
        let mut app = Self {
            focused: Pane::Fleets, roots: Vec::new(), monitor: None, snapshot: None, setup: None,
            message: None, load_failed: false, selected: 0, detail_scroll: 0,
            detail_section: 0, detail_target: None, detail_state: None,
            search: String::new(), searching: false, action: None, help: false,
        };
        app.load();
        app
    }
}

impl App {
    fn load(&mut self) {
        match config::load() {
            Ok(roots) => {
                self.load_failed = false;
                self.roots = roots;
                if self.roots.is_empty() {
                    self.setup = Some(Setup::default());
                    self.message = None;
                } else {
                    self.start_monitor();
                }
            }
            Err(error) => {
                self.load_failed = true;
                self.message = Some(format!("Configuration unavailable: {error}. Press r to retry."));
            }
        }
    }

    fn start_monitor(&mut self) {
        let selected = self.entries().get(self.selected).map(|entry| entry.id.clone());
        self.monitor = None;
        self.snapshot = None;
        self.detail_scroll = 0;
        self.detail_target = None;
        self.detail_state = None;
        if self.roots.is_empty() {
            self.message = Some("No roots configured. Press a to add one.".into());
            return;
        }
        let workers = std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
        match Monitor::start(self.roots.clone(), workers, Duration::from_secs(30)) {
            Ok(monitor) => {
                self.message = None;
                self.snapshot = Some(monitor.snapshot());
                self.monitor = Some(monitor);
                self.reselect(selected);
                self.sync_details();
            }
            Err(error) => self.message = Some(format!("Scan failed; results unavailable: {error}. Press r to retry.")),
        }
    }

    fn refresh(&mut self) {
        if let Some(monitor) = &self.monitor {
            monitor.refresh();
        } else {
            self.start_monitor();
        }
        self.reload_details();
    }

    /// Copy the latest background observation without performing a scan.
    pub fn tick(&mut self) {
        if let Some(monitor) = &self.monitor {
            self.apply_snapshot(monitor.snapshot());
        }
        self.poll_details();
        if self.action.as_mut().is_some_and(ActionUi::poll) { self.refresh(); }
    }

    fn apply_snapshot(&mut self, snapshot: MonitorSnapshot) {
        let selected = self.entries().get(self.selected).map(|entry| entry.id.clone());
        self.snapshot = Some(snapshot);
        self.reselect(selected);
        self.sync_details();
    }

    fn reselect(&mut self, previous: Option<EntryId>) {
        let entries = self.entries();
        let next = previous.as_ref().and_then(|id| entries.iter().position(|entry| &entry.id == id))
            .unwrap_or_else(|| self.selected.min(entries.len().saturating_sub(1)));
        if entries.get(next).map(|entry| &entry.id) != previous.as_ref() {
            self.detail_scroll = 0;
        }
        self.selected = next;
    }

    fn change_search(&mut self, change: impl FnOnce(&mut String)) {
        let selected = self.entries().get(self.selected).map(|entry| entry.id.clone());
        change(&mut self.search);
        self.reselect(selected);
        self.sync_details();
    }


    fn sync_details(&mut self) {
        let target = match self.entries().get(self.selected).map(|entry| &entry.id) {
            Some(EntryId::Repository(id)) => self.snapshot.as_ref().and_then(|snapshot| {
                snapshot.repositories.iter().find(|repo| &repo.id == id)
                    .map(|repo| (id.clone(), repo.path.clone()))
            }),
            _ => None,
        };
        if target != self.detail_target {
            self.detail_target = target;
            self.detail_scroll = 0;
            self.reload_details();
        }
    }

    fn reload_details(&mut self) {
        self.detail_state = self.detail_target.as_ref().map(|(_, path)| {
            let path = path.clone();
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || { let _ = sender.send(details::load(&path)); });
            DetailState::Loading(receiver)
        });
    }

    fn poll_details(&mut self) {
        let result = match &self.detail_state {
            Some(DetailState::Loading(receiver)) => receiver.try_recv(),
            _ => return,
        };
        match result {
            Ok(details) => self.detail_state = Some(DetailState::Ready(details)),
            Err(TryRecvError::Disconnected) => self.detail_state = Some(DetailState::Failed),
            Err(TryRecvError::Empty) => {}
        }
    }
    fn submit_setup(&mut self) {
        let setup = self.setup.as_mut().unwrap();
        setup.error = None;
        match setup.field {
            Field::Id => {
                if setup.input.trim().is_empty() || self.roots.iter().any(|root| root.id == setup.input) {
                    setup.error = Some("Enter a non-empty, unique root ID.".into());
                    return;
                }
                setup.id = std::mem::take(&mut setup.input);
                setup.field = Field::Directory;
            }
            Field::Directory => {
                if setup.input.is_empty() {
                    setup.error = Some("Enter a directory path.".into());
                    return;
                }
                setup.path = PathBuf::from(std::mem::take(&mut setup.input));
                setup.field = Field::Depth;
            }
            Field::Depth => match setup.input.parse::<usize>() {
                Ok(depth) => { setup.depth = depth; setup.input.clear(); setup.field = Field::Exclusions; }
                Err(_) => setup.error = Some("Enter a non-negative whole number.".into()),
            },
            Field::Exclusions => {
                let exclusions = setup.input.split(',').map(str::trim).filter(|s| !s.is_empty()).map(Into::into).collect();
                let root = RootConfig { id: setup.id.clone(), path: setup.path.clone(), options: DiscoveryOptions { max_depth: setup.depth, exclude_dirs: exclusions } };
                let mut roots = self.roots.clone();
                roots.push(root);
                match config::save(&roots) {
                    Ok(()) => { self.roots = roots; self.setup = None; self.start_monitor(); }
                    Err(error) => setup.error = Some(format!("Could not save configuration: {error}")),
                }
            }
        }
    }

    /// Handle a key and return whether the application should quit.
    pub fn handle(&mut self, key: KeyEvent) -> bool {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) { return false; }
        if self.help {
            match key.code {
                KeyCode::Esc | KeyCode::Char('?') => { self.help = false; self.detail_scroll = 0; }
                KeyCode::Down => self.detail_scroll = self.detail_scroll.saturating_add(1),
                KeyCode::Up => self.detail_scroll = self.detail_scroll.saturating_sub(1),
                _ => {}
            }
            return false;
        }
        if let Some(setup) = &mut self.setup {
            match key.code {
                KeyCode::Esc => self.setup = None,
                KeyCode::Enter => self.submit_setup(),
                KeyCode::Backspace => { setup.input.pop(); }
                KeyCode::Char(c) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => setup.input.push(c),
                _ => {}
            }
            return false;
        }
        if let Some(action) = &mut self.action {
            if action.handle(key) { self.action = None; }
            return false;
        }
        if self.searching {
            match key.code {
                KeyCode::Enter => self.searching = false,
                KeyCode::Esc => { self.searching = false; self.change_search(String::clear); }
                KeyCode::Backspace => self.change_search(|search| { search.pop(); }),
                KeyCode::Char(c) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => self.change_search(|search| search.push(c)),
                _ => {}
            }
            return false;
        }
        match key.code {
            KeyCode::Char('?') => { self.help = true; self.detail_scroll = 0; }
            KeyCode::Char('q') => return true,
            KeyCode::Tab | KeyCode::BackTab => self.focused = match self.focused { Pane::Fleets => Pane::Repository, Pane::Repository => Pane::Fleets },
            KeyCode::Char('x') => {
                if let Some((_, path)) = &self.detail_target { self.action = Some(ActionUi::new(path.clone())); }
                else { self.message = Some("Select a repository before opening actions.".into()); }
            }
            KeyCode::Char('a') if !self.load_failed => self.setup = Some(Setup::default()),
            KeyCode::Char('r') if self.load_failed => self.load(),
            KeyCode::Char('r') => self.refresh(),
            KeyCode::Char('/') if self.focused == Pane::Fleets => self.searching = true,
            KeyCode::Down if self.focused == Pane::Fleets => {
                let count = self.entries().len();
                if self.selected + 1 < count { self.selected += 1; self.detail_scroll = 0; }
            }
            KeyCode::Up if self.focused == Pane::Fleets => { self.selected = self.selected.saturating_sub(1); self.detail_scroll = 0; }
            KeyCode::Down if self.focused == Pane::Repository => self.detail_scroll = self.detail_scroll.saturating_add(1),
            KeyCode::Up if self.focused == Pane::Repository => self.detail_scroll = self.detail_scroll.saturating_sub(1),
            KeyCode::Right | KeyCode::Char('l') if self.focused == Pane::Repository => {
                self.detail_section = (self.detail_section + 1) % SECTIONS.len();
                self.detail_scroll = 0;
            }
            KeyCode::Left | KeyCode::Char('h') if self.focused == Pane::Repository => {
                self.detail_section = (self.detail_section + SECTIONS.len() - 1) % SECTIONS.len();
                self.detail_scroll = 0;
            }
            _ => {}
        }
        self.sync_details();
        false
    }

    fn entries(&self) -> Vec<Entry> {
        let Some(snapshot) = &self.snapshot else { return Vec::new() };
        let mut entries: Vec<_> = snapshot.repositories.iter().map(|repo| {
            let path = if repo.id.relative_path.as_os_str().is_empty() { ".".into() } else { repo.id.relative_path.display().to_string() };
            let status = match &repo.summary.status {
                Ok(status) if status.is_clean() => "clean",
                Ok(_) => "dirty",
                Err(_) => "status unavailable",
            };
            let branch = match &repo.summary.head {
                Ok(Head::Branch(branch)) => branch.as_str(),
                Ok(Head::Detached(commit)) => commit.as_str(),
                Err(_) => "HEAD unavailable",
            };
            Entry {
                id: EntryId::Repository(repo.id.clone()),
                label: format!("{} / {}  [{}; {}{}]", repo.id.root_id, path, status, branch, if repo.stale { "; stale" } else { "" }),
            }
        }).collect();
        entries.extend(snapshot.errors.iter().map(|error| Entry {
            id: EntryId::Error(error.clone()), label: format!("Discovery error: {error}"),
        }));
        if let Some(error) = &snapshot.watcher_error {
            entries.push(Entry { id: EntryId::Watcher, label: format!("Watcher error: {error}") });
        }
        if !self.search.is_empty() {
            let search = self.search.to_lowercase();
            entries.retain(|entry| entry.label.to_lowercase().contains(&search));
        }
        entries
    }

    fn details(&self) -> String {
        let Some(snapshot) = &self.snapshot else { return "Results unavailable.".into() };
        let entries = self.entries();
        match entries.get(self.selected).map(|entry| &entry.id) {
            Some(EntryId::Repository(id)) => {
                let repo = snapshot.repositories.iter().find(|repo| &repo.id == id).unwrap();
                let r = &repo.summary;
                let status = match &r.status { Ok(s) if s.is_clean() => "clean".to_string(), Ok(s) => format!("dirty ({} staged, {} unstaged, {} untracked)", s.staged.len(), s.unstaged.len(), s.untracked.len()), Err(e) => format!("unavailable: {e}") };
                let path = if id.relative_path.as_os_str().is_empty() { std::path::Path::new(".") } else { &id.relative_path };
                let mut text = format!("{} / {}\nPath: {}\nStatus: {}\n", id.root_id, path.display(), repo.path.display(), status);
                match &r.head {
                    Ok(Head::Branch(branch)) => text.push_str(&format!("Branch: {branch}\n")),
                    Ok(Head::Detached(commit)) => text.push_str(&format!("HEAD: detached at {commit}\n")),
                    Err(e) => text.push_str(&format!("HEAD unavailable: {e}\n")),
                }
                if repo.stale { text.push_str("Observation: stale\n"); }
                if let Some(error) = &repo.error { text.push_str(&format!("Observation error: {error}\n")); }
                for (name, error) in [
                    ("latest commit", r.latest_commit.as_ref().err()), ("activity", r.activity.as_ref().err()),
                    ("branches", r.branches.as_ref().err()), ("remotes", r.remotes.as_ref().err()),
                    ("stash", r.stash_count.as_ref().err()), ("upstream", r.upstream.as_ref().err()),
                ] { if let Some(error) = error { text.push_str(&format!("{name} unavailable: {error}\n")); } }
                let section = SECTIONS[self.detail_section];
                text.push_str(&format!("\n< {} >\n", section_name(section)));
                match &self.detail_state {
                    Some(DetailState::Loading(_)) => text.push_str("Loading...\n"),
                    Some(DetailState::Failed) | None => text.push_str("Details unavailable. Press r to retry.\n"),
                    Some(DetailState::Ready(details)) => match details.sections.iter().find(|(name, _)| *name == section) {
                        Some((_, Ok(content))) if !content.trim().is_empty() => text.push_str(content),
                        Some((_, Ok(_))) => text.push_str("No entries."),
                        Some((_, Err(error))) => text.push_str(&format!("Unavailable: {error}")),
                        None => text.push_str("Details unavailable."),
                    },
                }
                text
            }
            Some(EntryId::Error(error)) => format!("Discovery incomplete\nError: {error}"),
            Some(EntryId::Watcher) => format!("Watcher unavailable\n{}", snapshot.watcher_error.as_deref().unwrap_or("")),
            None if !self.search.is_empty() => "No matching entries.".into(),
            None => "No repositories discovered.".into(),
        }
    }
}

pub fn draw(frame: &mut Frame<'_>, app: &App) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 { return; }
    let show_header = area.height >= 6;
    let show_help = area.height >= 3;
    let sections = Layout::default().direction(Direction::Vertical).constraints([
        Constraint::Length(u16::from(show_header)), Constraint::Min(0), Constraint::Length(u16::from(show_help)),
    ]).split(area);
    if show_header {
        frame.render_widget(Paragraph::new(" LAZYFLEET  /  fleet workspace").style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)), sections[0]);
    }
    let panes = Layout::default().direction(if area.width < 60 { Direction::Vertical } else { Direction::Horizontal })
        .constraints([Constraint::Percentage(40), Constraint::Percentage(60)]).split(sections[1]);
    let block = |title, pane| Block::default().title(title).borders(Borders::ALL).border_style(if app.focused == pane {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else { Style::default().fg(Color::DarkGray) });
    let entries = app.entries();
    let list = if let Some(message) = &app.message { message.clone() } else if entries.is_empty() {
        if app.search.is_empty() { "No repositories discovered.".into() } else { "No matching entries.".into() }
    } else {
        entries.iter().enumerate().map(|(i, entry)| format!("{} {}", if i == app.selected { ">" } else { " " }, entry.label)).collect::<Vec<_>>().join("\n")
    };
    let visible = panes[0].height.saturating_sub(2) as usize;
    let scroll = app.selected.saturating_add(1).saturating_sub(visible).min(u16::MAX as usize) as u16;
    let title = if app.searching { format!(" Search: {}_ ", app.search) } else if !app.search.is_empty() { format!(" Search: {} ", app.search) } else { " Fleets ".into() };
    frame.render_widget(Paragraph::new(list).block(block(title, Pane::Fleets)).scroll((scroll, 0)), panes[0]);
    let detail = if let Some(setup) = &app.setup {
        let prompt = match setup.field {
            Field::Id => "Root ID (unique):",
            Field::Directory => "Root directory path:",
            Field::Depth => "Maximum depth (0 = root only):",
            Field::Exclusions => "Excluded directory names (comma-separated; blank for none):",
        };
        format!("Add root\n{prompt}\n{}\n{}\nEnter: next/save  Esc: cancel", setup.input, setup.error.as_deref().unwrap_or(""))
    } else if let Some(action) = &app.action { action.text() } else if app.help {
        "Keyboard help\nTab: switch panes\nUp/Down: select or scroll\nLeft/Right: detail section\n/: search; Enter: accept; Esc: clear\nx: repository actions\na: add root\nr: refresh\nq: quit\n?: close help".into()
    } else { app.details() };
    let title = if app.action.is_some() { " Actions ".to_string() } else if app.help { " Help ".to_string() } else if app.setup.is_some() { " Repository ".to_string() } else { format!(" Repository / {} ", section_name(SECTIONS[app.detail_section])) };
    let scroll = if let Some(action) = &app.action { action.scroll(panes[1].height) } else if app.setup.is_some() { 0 } else { app.detail_scroll };
    frame.render_widget(Paragraph::new(detail).block(block(title, Pane::Repository)).wrap(Wrap { trim: false }).scroll((scroll, 0)), panes[1]);

    if show_help {
        let help = if app.setup.is_some() { " Enter: next/save  Esc: cancel" } else if app.action.is_some() { " Actions: follow prompts; Esc cancels" } else if app.help { " ?: close help" } else if app.searching { " Type to filter  Enter: accept  Esc: clear" } else if area.width < 38 { "?: help  x: actions  q: quit" } else { " ?: help  Tab: pane  Up/Down: select/scroll  Left/Right: section  /: search  x: actions  a: add root  r: refresh  q: quit" };
        frame.render_widget(Paragraph::new(help), sections[2]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventState, KeyModifiers};
    use ratatui::{backend::TestBackend, Terminal};

    fn empty_app() -> App {
        App { focused: Pane::Fleets, roots: Vec::new(), monitor: None, snapshot: None, setup: None, message: None, load_failed: false, selected: 0, detail_scroll: 0, detail_section: 0, detail_target: None, detail_state: None, search: String::new(), searching: false, action: None, help: false }
    }
    fn key(code: KeyCode) -> KeyEvent { KeyEvent::new(code, KeyModifiers::NONE) }
    fn type_text(app: &mut App, text: &str) { for c in text.chars() { app.handle(key(KeyCode::Char(c))); } }
    fn screen(app: &App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height).map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }
    #[test]
    fn setup_collects_fields_and_rejects_invalid_depth() {
        let mut app = empty_app();
        app.handle(key(KeyCode::Char('a')));
        assert!(screen(&app, 100, 12).contains("Root ID"));
        app.handle(key(KeyCode::Enter));
        assert!(screen(&app, 100, 12).contains("non-empty, unique"));
        type_text(&mut app, "work"); app.handle(key(KeyCode::Enter));
        type_text(&mut app, "/tmp/work"); app.handle(key(KeyCode::Enter));
        type_text(&mut app, "bad"); app.handle(key(KeyCode::Enter));
        assert!(screen(&app, 100, 12).contains("non-negative"));
        for _ in 0..3 { app.handle(key(KeyCode::Backspace)); }
        type_text(&mut app, "2"); app.handle(key(KeyCode::Enter));
        assert!(screen(&app, 100, 12).contains("Excluded directory names"));
        let setup = app.setup.as_ref().unwrap();
        assert_eq!((&*setup.id, &setup.path, setup.depth), ("work", &PathBuf::from("/tmp/work"), 2));
        app.handle(key(KeyCode::Esc));
        assert!(app.setup.is_none());
    }
    fn repository(root: &str, name: &str, branch: &str) -> fleet_watch::MonitoredRepository {
        fn failed() -> std::io::Error { std::io::Error::other("query failed") }
        fleet_watch::MonitoredRepository {
            id: RepositoryId { root_id: root.into(), relative_path: name.into() },
            path: format!("/{root}/{name}").into(),
            worktrees: None,
            summary: std::sync::Arc::new(fleet_core::Repository {
                path: format!("/{root}/{name}").into(), head: Ok(Head::Branch(branch.into())),
                status: Err(failed()), latest_commit: Err(failed()), activity: Err(failed()),
                branches: Err(failed()), remotes: Err(failed()), stash_count: Err(failed()), upstream: Err(failed()),
            }),
            observed_at: std::time::SystemTime::UNIX_EPOCH, last_change: None, stale: false, error: None,
        }
    }

    fn snapshot(repositories: Vec<fleet_watch::MonitoredRepository>) -> MonitorSnapshot {
        MonitorSnapshot { repositories, ..MonitorSnapshot::default() }
    }

    #[test]
    fn details_sections_navigate_and_show_empty_and_errors() {
        let mut app = empty_app();
        app.apply_snapshot(snapshot(vec![repository("work", "project", "main")]));
        app.detail_state = Some(DetailState::Ready(Details { sections: vec![
            (Section::Status, Ok("working tree".into())),
            (Section::Staged, Ok(String::new())),
            (Section::Unstaged, Err("permission denied".into())),
        ] }));
        assert!(app.details().contains("working tree"));
        app.handle(key(KeyCode::Tab));
        app.handle(key(KeyCode::Down));
        app.handle(key(KeyCode::Right));
        assert_eq!(app.detail_scroll, 0);
        assert!(app.details().contains("No entries."));
        app.handle(key(KeyCode::Right));
        assert!(app.details().contains("Unavailable: permission denied"));
        app.handle(key(KeyCode::Left));
        assert!(app.details().contains("No entries."));
    }

    #[test]
    fn changing_selection_discards_old_result_and_disconnection_is_visible() {
        let mut app = empty_app();
        app.apply_snapshot(snapshot(vec![repository("work", "first", "main"), repository("work", "second", "main")]));
        let (old_sender, old_receiver) = mpsc::channel();
        app.detail_state = Some(DetailState::Loading(old_receiver));
        app.handle(key(KeyCode::Down));
        assert!(old_sender.send(Details { sections: vec![(Section::Status, Ok("old result".into()))] }).is_err());
        let (sender, receiver) = mpsc::channel();
        app.detail_state = Some(DetailState::Loading(receiver));
        assert!(app.details().contains("Loading..."));
        drop(sender);
        app.poll_details();
        assert!(app.details().contains("Details unavailable. Press r to retry."));
    }

    #[test]
    fn loading_result_is_applied_and_refresh_replaces_it() {
        let mut app = empty_app();
        app.apply_snapshot(snapshot(vec![repository("work", "project", "main")]));
        let (sender, receiver) = mpsc::channel();
        app.detail_state = Some(DetailState::Loading(receiver));
        assert!(sender.send(Details { sections: vec![(Section::Status, Ok("new result".into()))] }).is_ok());
        app.poll_details();
        assert!(app.details().contains("new result"));
        app.reload_details();
        assert!(app.details().contains("Loading..."));
    }

    #[test]
    fn selection_follows_identity_across_snapshots_and_disappearance() {
        let mut app = empty_app();
        app.apply_snapshot(snapshot(vec![repository("one", "project", "first"), repository("two", "project", "second")]));
        assert!(app.details().contains("Branch: first"));
        assert!(app.details().contains("Status: unavailable: query failed"));
        app.handle(key(KeyCode::Down));
        assert!(app.details().starts_with("two / project"));
        assert!(app.details().contains("Branch: second"));
        app.detail_scroll = 2;
        app.apply_snapshot(snapshot(vec![repository("two", "project", "new"), repository("one", "project", "first")]));
        assert!(app.details().starts_with("two / project"));
        assert!(app.details().contains("Branch: new"));
        assert_eq!(app.detail_scroll, 2);
        app.apply_snapshot(snapshot(vec![repository("one", "project", "first")]));
        assert!(app.details().starts_with("one / project"));
        assert_eq!(app.detail_scroll, 0);
        app.apply_snapshot(snapshot(vec![]));
        assert_eq!(app.details(), "No repositories discovered.");
        assert_eq!(app.selected, 0);
    }

    #[test]
    fn search_filters_and_selects_matching_repository() {
        let mut app = empty_app();
        app.apply_snapshot(snapshot(vec![repository("work", "alpha", "main"), repository("home", "beta", "other")]));
        app.handle(key(KeyCode::Char('/')));
        type_text(&mut app, "BETA");
        assert_eq!(app.entries().len(), 1);
        assert!(app.details().starts_with("home / beta"));
        app.handle(key(KeyCode::Enter));
        app.handle(key(KeyCode::Char('/')));
        app.handle(key(KeyCode::Esc));
        assert!(app.search.is_empty());
        assert!(app.details().starts_with("home / beta"));
        app.handle(key(KeyCode::Char('/')));
        type_text(&mut app, "not found");
        assert_eq!(app.details(), "No matching entries.");
    }

    #[test]
    fn stale_and_monitor_errors_are_visible_and_selectable() {
        let mut app = empty_app();
        let mut repo = repository("work", "project", "main");
        repo.stale = true;
        repo.error = Some("query failed".into());
        let mut state = snapshot(vec![repo]);
        state.errors.push("work: /private: permission denied".into());
        state.watcher_error = Some("watch unavailable".into());
        app.apply_snapshot(state);
        assert!(app.entries()[0].label.contains("stale"));
        assert!(app.details().contains("Observation: stale"));
        assert!(app.details().contains("Observation error: query failed"));
        app.handle(key(KeyCode::Down));
        assert!(app.details().contains("Discovery incomplete"));
        assert!(app.details().contains("permission denied"));
        app.handle(key(KeyCode::Down));
        assert!(app.details().contains("watch unavailable"));
    }
    #[test]
    fn navigation_and_release_events() {
        let mut app = empty_app();
        app.handle(key(KeyCode::Tab)); assert_eq!(app.focused, Pane::Repository);
        app.handle(key(KeyCode::BackTab)); assert_eq!(app.focused, Pane::Fleets);
        let release = KeyEvent::new_with_kind_and_state(KeyCode::Char('q'), KeyModifiers::NONE, KeyEventKind::Release, KeyEventState::NONE);
        assert!(!app.handle(release)); assert!(app.handle(key(KeyCode::Char('q'))));
        for (width, height) in [(1, 1), (2, 2), (10, 3), (25, 12)] { screen(&app, width, height); }
    }
}
