use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use fleet_core::{DiscoveryOptions, MultiRootFleet, RootConfig};
use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};

use crate::config;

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

impl Default for Setup {
    fn default() -> Self {
        Self { field: Field::Id, input: String::new(), id: String::new(), path: PathBuf::new(), depth: 0, error: None }
    }
}

pub struct App {
    focused: Pane,
    roots: Vec<RootConfig>,
    fleet: Option<MultiRootFleet>,
    setup: Option<Setup>,
    message: Option<String>,
    load_failed: bool,
    selected: usize,
    detail_scroll: u16,
}

impl Default for App {
    fn default() -> Self {
        let mut app = Self {
            focused: Pane::Fleets, roots: Vec::new(), fleet: None, setup: None,
            message: None, load_failed: false, selected: 0, detail_scroll: 0,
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
                    self.refresh();
                }
            }
            Err(error) => {
                self.load_failed = true;
                self.message = Some(format!("Configuration unavailable: {error}. Press r to retry."));
            }
        }
    }

    fn refresh(&mut self) {
        self.selected = 0;
        self.detail_scroll = 0;
        self.fleet = None;
        if self.roots.is_empty() {
            self.message = Some("No roots configured. Press a to add one.".into());
            return;
        }
        match config::scan(&self.roots) {
            Ok(fleet) => {
                self.message = None;
                self.fleet = Some(fleet);
            }
            Err(error) => self.message = Some(format!("Scan failed; results unavailable: {error}")),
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
                    Ok(()) => { self.roots = roots; self.setup = None; self.refresh(); }
                    Err(error) => setup.error = Some(format!("Could not save configuration: {error}")),
                }
            }
        }
    }

    /// Handle a key and return whether the application should quit.
    pub fn handle(&mut self, key: KeyEvent) -> bool {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) { return false; }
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
        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Tab | KeyCode::BackTab => self.focused = match self.focused { Pane::Fleets => Pane::Repository, Pane::Repository => Pane::Fleets },
            KeyCode::Char('a') if !self.load_failed => self.setup = Some(Setup::default()),
            KeyCode::Char('r') if self.load_failed => self.load(),
            KeyCode::Char('r') => self.refresh(),
            KeyCode::Down if self.focused == Pane::Fleets => {
                let count = self.fleet.as_ref().map_or(0, |f| f.repositories.len() + f.errors.len());
                if self.selected + 1 < count { self.selected += 1; self.detail_scroll = 0; }
            }
            KeyCode::Up if self.focused == Pane::Fleets => { self.selected = self.selected.saturating_sub(1); self.detail_scroll = 0; }
            KeyCode::Down if self.focused == Pane::Repository => self.detail_scroll = self.detail_scroll.saturating_add(1),
            KeyCode::Up if self.focused == Pane::Repository => self.detail_scroll = self.detail_scroll.saturating_sub(1),
            _ => {}
        }
        false
    }

    fn entries(&self) -> Vec<String> {
        let Some(fleet) = &self.fleet else { return Vec::new() };
        let mut entries: Vec<_> = fleet.repositories.iter().map(|repo| {
            let path = if repo.id.relative_path.as_os_str().is_empty() { ".".into() } else { format!("{:?}", repo.id.relative_path) };
            format!("{} / {}", repo.id.root_id, path)
        }).collect();
        entries.extend(fleet.errors.iter().map(|error| format!("{} / {:?}: discovery error", error.root_id, error.error.path)));
        entries
    }

    fn details(&self) -> String {
        let Some(fleet) = &self.fleet else { return "Results unavailable.".into() };
        if let Some(repo) = fleet.repositories.get(self.selected) {
            let r = &repo.repository;
            let status = match &r.status { Ok(s) if s.is_clean() => "clean".to_string(), Ok(s) => format!("dirty ({} staged, {} unstaged, {} untracked)", s.staged.len(), s.unstaged.len(), s.untracked.len()), Err(e) => format!("unavailable: {e}") };
            let mut text = format!("{} / {:?}\nStatus: {}\n", repo.id.root_id, if repo.id.relative_path.as_os_str().is_empty() { std::path::Path::new(".") } else { &repo.id.relative_path }, status);
            match &r.head { Ok(head) => text.push_str(&format!("HEAD: {head:?}\n")), Err(e) => text.push_str(&format!("HEAD unavailable: {e}\n")) }
            for (name, error) in [
                ("latest commit", r.latest_commit.as_ref().err()), ("activity", r.activity.as_ref().err()),
                ("branches", r.branches.as_ref().err()), ("remotes", r.remotes.as_ref().err()),
                ("stash", r.stash_count.as_ref().err()), ("upstream", r.upstream.as_ref().err()),
            ] { if let Some(error) = error { text.push_str(&format!("{name} unavailable: {error}\n")); } }
            text
        } else if let Some(error) = fleet.errors.get(self.selected.saturating_sub(fleet.repositories.len())) {
            format!("Discovery incomplete\nRoot: {}\nPath: {:?}\nError: {}", error.root_id, error.error.path, error.error.error)
        } else if fleet.errors.is_empty() { "No repositories discovered.".into() } else { "Discovery incomplete.".into() }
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
        "No repositories discovered.".into()
    } else {
        entries.iter().enumerate().map(|(i, entry)| format!("{} {}", if i == app.selected { ">" } else { " " }, entry)).collect::<Vec<_>>().join("\n")
    };
    let visible = panes[0].height.saturating_sub(2) as usize;
    let scroll = app.selected.saturating_add(1).saturating_sub(visible).min(u16::MAX as usize) as u16;
    frame.render_widget(Paragraph::new(list).block(block(" Fleets ", Pane::Fleets)).scroll((scroll, 0)), panes[0]);
    let detail = if let Some(setup) = &app.setup {
        let prompt = match setup.field {
            Field::Id => "Root ID (unique):",
            Field::Directory => "Root directory path:",
            Field::Depth => "Maximum depth (0 = root only):",
            Field::Exclusions => "Excluded directory names (comma-separated; blank for none):",
        };
        format!("Add root\n{prompt}\n{}\n{}\nEnter: next/save  Esc: cancel", setup.input, setup.error.as_deref().unwrap_or(""))
    } else { app.details() };
    frame.render_widget(Paragraph::new(detail).block(block(" Repository ", Pane::Repository)).wrap(Wrap { trim: false }).scroll((if app.setup.is_some() { 0 } else { app.detail_scroll }, 0)), panes[1]);
    if show_help {
        let help = if app.setup.is_some() { " Enter: next/save  Esc: cancel" } else if area.width < 38 { "Tab switch  a add  r refresh  q quit" } else { " Tab: switch pane  Up/Down: select/scroll  a: add root  r: refresh  q: quit" };
        frame.render_widget(Paragraph::new(help), sections[2]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventState, KeyModifiers};
    use ratatui::{backend::TestBackend, Terminal};

    fn empty_app() -> App {
        App { focused: Pane::Fleets, roots: Vec::new(), fleet: None, setup: None, message: None, load_failed: false, selected: 0, detail_scroll: 0 }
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
    #[test]
    fn duplicate_names_keep_root_identity_and_failed_status_is_unavailable() {
        fn failed() -> std::io::Error { std::io::Error::other("query failed") }
        fn repository(root: &str) -> fleet_core::IdentifiedRepository {
            fleet_core::IdentifiedRepository {
                id: fleet_core::RepositoryId { root_id: root.into(), relative_path: "project".into() },
                repository: fleet_core::Repository {
                    path: "/unused".into(), head: Err(failed()), status: Err(failed()),
                    latest_commit: Err(failed()), activity: Err(failed()), branches: Err(failed()),
                    remotes: Err(failed()), stash_count: Err(failed()), upstream: Err(failed()),
                },
            }
        }
        let mut app = empty_app();
        app.fleet = Some(MultiRootFleet { roots: vec![], repositories: vec![repository("one"), repository("two")], errors: vec![] });
        let text = screen(&app, 100, 12);
        assert!(text.contains("one /"));
        assert!(text.contains("two /"));
        assert!(text.contains("Status: unavailable: query failed"));
        assert!(!text.contains("Status: clean"));
        app.handle(key(KeyCode::Down));
        assert!(app.details().starts_with("two /"));
    }
    #[test]
    fn discovery_errors_are_selectable_and_mark_results_incomplete() {
        let mut app = empty_app();
        app.fleet = Some(MultiRootFleet { roots: vec![], repositories: vec![], errors: vec![fleet_core::RootDiscoveryError {
            root_id: "work".into(), error: fleet_core::DiscoveryError { path: "/tmp/work/private".into(), error: std::io::Error::other("permission denied") },
        }] });
        let text = screen(&app, 100, 12);
        assert!(text.contains("work /"));
        assert!(text.contains("Discovery incomplete"));
        assert!(text.contains("permission denied"));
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
