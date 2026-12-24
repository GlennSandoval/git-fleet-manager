mod browser;
mod diff;
mod filter;
mod log;

use std::{borrow::Cow, path::Path, sync::Arc, time::Instant};

use crate::fetch::AutoFetch;
use crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
use diff::DiffView;
use fleet_core::{Head, Status};
use fleet_watch::{MonitorSnapshot, MonitoredRepository};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Style, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph, Wrap},
};

#[derive(Default)]
pub(super) struct Dashboard {
    snapshot: MonitorSnapshot,
    pub(super) agents: crate::rex::Agents,
    fetch: Option<AutoFetch>,
    filter: filter::Filter,
    // Selection and mouse rows index this view, never the unfiltered snapshot.
    visible: Vec<usize>,
    selected: usize,
    active_list: ListPane,
    repositories_collapsed: bool,
    log_collapsed: bool,
    files: FileList,
    diff: Option<DiffView>,
    difftastic: bool,
    pub(super) lazygit: bool,
    pub(super) action_error: Option<String>,
    pub(super) pending_focus: Option<Arc<crate::rex::Target>>,
    log: log::Log,
    open_links: crate::config::OpenLinks,
    link_preview: Option<Arc<str>>,
    wide_available: bool,
    layout: PaneLayout,
    clicked_row: Option<usize>,
    mouse_areas: MouseAreas,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PaneLayout {
    #[default]
    Wide,
    Compact,
    Split,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ListPane {
    #[default]
    Repositories,
    Files,
    History,
}

#[derive(Default)]
struct FileList {
    selected: usize,
    offset: usize,
    rows: Rect,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Staged,
    Unstaged,
    Untracked,
}

impl FileKind {
    fn label(self) -> Span<'static> {
        match self {
            Self::Staged => "staged   ".green(),
            Self::Unstaged => "unstaged ".yellow(),
            Self::Untracked => "untracked".magenta(),
        }
    }
}

fn files(status: &Status) -> impl Iterator<Item = (FileKind, &Path)> {
    [
        (FileKind::Staged, &status.staged),
        (FileKind::Unstaged, &status.unstaged),
        (FileKind::Untracked, &status.untracked),
    ]
    .into_iter()
    .flat_map(|(kind, paths)| paths.iter().map(move |path| (kind, path.as_path())))
}

fn file_at(repo: &MonitoredRepository, index: usize) -> Option<(FileKind, &Path)> {
    if repo.stale {
        return None;
    }
    files(repo.summary.status.as_ref().ok()?).nth(index)
}

#[derive(Default)]
struct MouseAreas {
    repositories: Rect,
    rows: Rect,
    first: usize,
    details: Rect,
    main: Rect,
}

enum State {
    Stale,
    Dirty,
    Clean,
}

fn state(repo: &MonitoredRepository) -> State {
    match &repo.summary.status {
        Err(_) => State::Stale,
        _ if repo.stale => State::Stale,
        Ok(status) if !status.is_clean() => State::Dirty,
        _ => State::Clean,
    }
}

impl Dashboard {
    pub(super) fn new(config: crate::config::Config) -> Self {
        Self {
            difftastic: config.difftastic && diff::has_difftastic(),
            log: if config.render_markdown {
                log::Log::new()
            } else {
                log::Log::default()
            },
            fetch: AutoFetch::new(&config),
            open_links: config.open_links,
            ..Self::default()
        }
    }

    pub(super) fn update(&mut self, snapshot: MonitorSnapshot) {
        if let Some(fetch) = &mut self.fetch {
            fetch.tick(&snapshot.repositories, Instant::now());
        }
        let old_snapshot = std::mem::replace(&mut self.snapshot, snapshot);
        let previous = self
            .visible
            .get(self.selected)
            .map(|&i| &old_snapshot.repositories[i]);
        let repos = &self.snapshot.repositories;
        self.filter.collect(
            repos,
            &self.agents,
            &mut self.visible,
            previous.map(|repo| &repo.id),
        );
        let next =
            previous.and_then(|old| self.visible.iter().position(|&i| repos[i].id == old.id));
        if let (Some(old), Some(next)) = (previous, next) {
            self.selected = next;
            let repo = &repos[self.visible[next]];
            self.log.update_agents(repo, repos, &self.agents);
            if repo.stale || !Arc::ptr_eq(&old.summary, &repo.summary) {
                self.log.invalidate(repo);
                let selected = file_at(old, self.files.selected).and_then(|file| {
                    let status = repo.summary.status.as_ref().ok()?;
                    files(status).enumerate().find(|(_, item)| *item == file)
                });
                if let Some((index, (kind, path))) = selected.filter(|_| !repo.stale) {
                    self.files.selected = index;
                    if let Some(diff) = &mut self.diff {
                        diff.load(&repo.path, kind, path, self.difftastic);
                    }
                } else {
                    self.diff = None;
                }
            }
        } else {
            self.selected = self.selected.min(self.visible.len().saturating_sub(1));
            self.reset_details();
        }
        self.mark_seen();
    }

    fn selected_repo(&self) -> Option<&MonitoredRepository> {
        Some(&self.snapshot.repositories[*self.visible.get(self.selected)?])
    }

    fn reset_details(&mut self) {
        self.files = FileList::default();
        self.diff = None;
        self.active_list = ListPane::Repositories;
        self.clicked_row = None;
        if let Some(&i) = self.visible.get(self.selected) {
            let repos = &self.snapshot.repositories;
            self.log.update_agents(&repos[i], repos, &self.agents);
            self.log.invalidate(&repos[i]);
        }
    }

    pub(super) fn move_by(&mut self, delta: isize) {
        let last = self.visible.len().saturating_sub(1);
        let next = self.selected.saturating_add_signed(delta).min(last);
        self.select(next, None);
    }

    fn scroll_repositories(&mut self, delta: isize) {
        let row = self.selected.saturating_sub(self.mouse_areas.first);
        self.move_by(delta);
        self.clicked_row = Some(row);
    }

    fn focus_list(&mut self, list: ListPane) {
        self.active_list = list;
        if let Some(diff) = &mut self.diff {
            diff.focused = false;
        }
    }

    fn select(&mut self, next: usize, clicked_row: Option<usize>) {
        self.focus_list(ListPane::Repositories);
        if !self.repositories_collapsed && next != self.selected {
            self.selected = if self.filter.unseen_only() {
                self.visible.remove(self.selected);
                next - usize::from(next > self.selected)
            } else {
                next
            };
            self.mark_seen();
            self.reset_details();
            self.clicked_row = clicked_row;
        }
    }

    fn jump_to(&mut self, forward: bool, matches: impl Fn(&Self, &MonitoredRepository) -> bool) {
        if self.repositories_collapsed {
            return;
        }
        let len = self.visible.len();
        for step in 1..len {
            let offset = if forward { step } else { len - step };
            let next = (self.selected + offset) % len;
            let repo = &self.snapshot.repositories[self.visible[next]];
            if matches(self, repo) {
                self.select(next, None);
                break;
            }
        }
    }

    fn scroll_files(&mut self, delta: isize) {
        let next = self.files.selected.saturating_add_signed(delta);
        let Some(repo) = self.selected_repo() else {
            return;
        };
        if next != self.files.selected && file_at(repo, next).is_some() {
            self.files.selected = next;
            if let Some(diff) = &self.diff {
                self.open_diff(diff.focused);
            }
        }
    }

    fn open_diff(&mut self, focused: bool) {
        if self.log_collapsed {
            return;
        }
        let Some(repo) = self.selected_repo() else {
            return;
        };
        if let Some((kind, path)) = file_at(repo, self.files.selected) {
            let mut diff = DiffView::default();
            diff.focused = focused;
            diff.load(&repo.path, kind, path, self.difftastic);
            if self.active_list == ListPane::History {
                self.active_list = ListPane::Files;
            }
            self.diff = Some(diff);
        }
    }

    pub(super) fn lazygit_path(&self) -> Option<&Path> {
        if !self.lazygit || self.link_preview.is_some() {
            return None;
        }
        Some(&self.selected_repo()?.path)
    }

    pub(super) fn loading(&self) -> bool {
        self.diff.as_ref().is_some_and(DiffView::pending) || self.log.pending()
    }

    fn set_collapsed(&mut self, pane: ListPane, collapsed: bool) -> bool {
        match pane {
            ListPane::Repositories => self.repositories_collapsed = collapsed,
            ListPane::History => {
                self.log_collapsed = collapsed;
                self.diff = None;
            }
            ListPane::Files => return false,
        }
        self.focus_list(pane);
        true
    }

    pub(super) fn key(&mut self, key: KeyCode) -> bool {
        self.action_error = None;
        if self.link_preview.take().is_some() {
            return true;
        }
        if self.filtering() || matches!(key, KeyCode::Char('/' | 'f')) {
            self.filter_key(key);
            return true;
        }
        if let KeyCode::Char(symbol @ ('-' | '+')) = key {
            let pane = if self.diff.as_ref().is_some_and(|diff| diff.focused) {
                ListPane::History
            } else {
                self.active_list
            };
            if symbol == '+' && self.diff.is_some() && pane == ListPane::History {
                return false;
            }
            return self.set_collapsed(pane, symbol == '-');
        }
        let diff_focused = self.diff.as_ref().is_some_and(|diff| diff.focused);
        match (key, self.diff.as_mut()) {
            (KeyCode::Char('l'), _) if self.wide_available => {
                self.layout = match self.layout {
                    PaneLayout::Wide => PaneLayout::Compact,
                    PaneLayout::Compact => PaneLayout::Split,
                    PaneLayout::Split => PaneLayout::Wide,
                };
            }
            (KeyCode::Char('n' | 'N'), _) => {
                self.jump_to(key == KeyCode::Char('n'), |app, repo| {
                    app.filter.unseen(repo)
                });
            }
            (KeyCode::Char('A'), _) => {
                self.jump_to(true, |app, repo| app.agents.attention(&repo.path));
            }
            (KeyCode::Char('G'), _)
                if self.active_list == ListPane::Repositories && !diff_focused =>
            {
                let Some(repo) = self.selected_repo() else {
                    return false;
                };
                match self.agents.at(&repo.path) {
                    [] => self.action_error = Some("No Rex agent in this checkout".into()),
                    [agent] => self.pending_focus = Some(Arc::clone(&agent.target)),
                    _ => {
                        self.diff = None;
                        self.log_collapsed = false;
                        self.log.show_agents();
                        self.focus_list(ListPane::History);
                    }
                }
            }
            (KeyCode::Tab, _) if self.visible.is_empty() => return false,
            (KeyCode::Tab, Some(diff)) if diff.focused => self.focus_list(ListPane::Repositories),
            (KeyCode::Tab, _) if self.active_list == ListPane::Repositories => {
                self.focus_list(ListPane::Files);
            }
            (KeyCode::Tab, Some(diff)) => diff.focused = true,
            (KeyCode::Tab, None) if self.active_list == ListPane::Files => {
                self.focus_list(ListPane::History);
            }
            (KeyCode::Tab, None) => self.focus_list(ListPane::Repositories),
            (KeyCode::Char('1'), _) => self.focus_list(ListPane::Repositories),
            (KeyCode::Char('2'), _) if !self.snapshot.repositories.is_empty() => {
                self.focus_list(ListPane::Files);
            }
            (KeyCode::Char('3') | KeyCode::Enter, Some(diff)) => diff.focused = true,
            (KeyCode::Char('3'), None) if !self.snapshot.repositories.is_empty() => {
                self.focus_list(ListPane::History);
            }
            (_, None)
                if self.log_collapsed
                    && self.active_list == ListPane::History
                    && key != KeyCode::Esc =>
            {
                return false;
            }
            (KeyCode::Char('[' | ']'), None) if self.active_list == ListPane::History => {
                self.log.switch_tab(key == KeyCode::Char(']'));
            }
            (KeyCode::Left | KeyCode::Right, None) if self.active_list == ListPane::History => {
                return self.log.pan(if key == KeyCode::Left { -8 } else { 8 });
            }
            (KeyCode::Char('G') | KeyCode::Enter, None)
                if self.active_list == ListPane::History && self.log.selected_agent().is_some() =>
            {
                if self.selected_repo().is_some_and(|repo| !repo.stale) {
                    self.pending_focus = self.log.selected_agent().cloned();
                }
            }
            (KeyCode::Enter, None) => self.open_diff(true),
            (KeyCode::Esc, Some(_)) => self.diff = None,
            (KeyCode::Esc, None) if self.active_list != ListPane::Repositories => {
                self.focus_list(ListPane::Repositories);
            }
            (KeyCode::Esc, None) if self.filter.active() => self.filter_key(key),
            (KeyCode::Char('['), _) => self.scroll_files(-1),
            (KeyCode::Char(']'), _) => self.scroll_files(1),
            (_, Some(diff)) if diff.focused => return diff.key(key),
            (KeyCode::PageUp | KeyCode::PageDown, None)
                if self.active_list == ListPane::History =>
            {
                let page = self.mouse_areas.main.height.saturating_sub(2).max(1) as isize;
                return self
                    .log
                    .scroll(if key == KeyCode::PageUp { -page } else { page });
            }
            (KeyCode::PageUp | KeyCode::PageDown, _)
                if self.active_list == ListPane::Repositories =>
            {
                let page = self.mouse_areas.rows.height as isize;
                if page == 0 || page as usize >= self.visible.len() {
                    return false;
                }
                self.scroll_repositories(if key == KeyCode::PageUp { -page } else { page });
            }
            _ => {
                let delta = match key {
                    KeyCode::Up | KeyCode::Char('k') => -1,
                    KeyCode::Down | KeyCode::Char('j') => 1,
                    _ => return false,
                };
                match self.active_list {
                    ListPane::Repositories => self.move_by(delta),
                    ListPane::Files => self.scroll_files(delta),
                    ListPane::History => return self.log.scroll(delta),
                }
            }
        }
        true
    }

    pub(super) fn mouse(&mut self, event: MouseEvent) -> bool {
        if self.filtering() {
            return false;
        }
        if self.link_preview.is_some() {
            if event.kind == MouseEventKind::Down(MouseButton::Left) {
                self.link_preview = None;
                return true;
            }
            return false;
        }
        let pos = Position::new(event.column, event.row);
        let rows = self.mouse_areas.rows;
        let delta = match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let on_symbol = |pane: Rect| !pane.is_empty() && indicator_area(pane).contains(pos);
                if on_symbol(self.mouse_areas.repositories) {
                    return self
                        .set_collapsed(ListPane::Repositories, !self.repositories_collapsed);
                }
                if on_symbol(self.mouse_areas.main) {
                    return self.set_collapsed(ListPane::History, !self.log_collapsed);
                }
                if self.mouse_areas.details.contains(pos) {
                    self.focus_list(ListPane::Files);
                    if self.files.rows.contains(pos) {
                        self.files.selected =
                            self.files.offset + usize::from(event.row - self.files.rows.y);
                        self.open_diff(false);
                    }
                } else if rows.contains(pos) {
                    let row = usize::from(event.row - rows.y);
                    self.select(self.mouse_areas.first + row, Some(row));
                } else if self.mouse_areas.repositories.contains(pos) {
                    self.focus_list(ListPane::Repositories);
                } else if self.mouse_areas.main.contains(pos) {
                    if let Some(diff) = &mut self.diff {
                        diff.focused = true;
                    } else {
                        self.focus_list(ListPane::History);
                        if self.log_collapsed {
                            return true;
                        }
                        if let Some(url) = self.log.click(pos) {
                            if !browser::open_link(self.open_links, &url) {
                                self.link_preview = Some(url);
                            }
                        }
                    }
                } else {
                    return false;
                }
                return true;
            }
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::ScrollDown => 1,
            _ => return false,
        };
        if rows.contains(pos) && !self.repositories_collapsed {
            self.scroll_repositories(delta);
        } else if self.mouse_areas.details.contains(pos) {
            self.scroll_files(delta);
        } else if self.mouse_areas.main.contains(pos) && !self.log_collapsed {
            let Some(diff) = &mut self.diff else {
                return self.log.scroll(delta);
            };
            diff.scroll(delta);
        } else {
            return false;
        }
        true
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, multiple: bool) {
        self.mouse_areas = MouseAreas::default();
        self.files.rows = Rect::default();
        self.log.poll();
        let area = frame.area();
        let repos = &self.visible;
        let all = &self.snapshot.repositories;
        if let Some(url) = &self.link_preview {
            frame.render_widget(
                Paragraph::new(url.as_ref())
                    .block(panel("─README link · Esc close", true))
                    .wrap(Wrap { trim: false }),
                area,
            );
            return;
        }
        let warning = self
            .snapshot
            .errors
            .first()
            .map(|e| format!("Incomplete scan: {e}"))
            .or_else(|| {
                self.snapshot
                    .watcher_error
                    .as_ref()
                    .map(|e| format!("Watch error: {e}"))
            })
            .or_else(|| {
                let repo = self.selected_repo()?;
                self.fetch
                    .as_ref()?
                    .failed(repo)
                    .then(|| format!("Fetch failed: {}", repo.path.display()))
            });
        let warning = self.action_error.as_deref().or(warning.as_deref());
        self.wide_available = !repos.is_empty()
            && area.width >= 80
            && area.height >= 15 + u16::from(warning.is_some());
        if area.width < 34 || area.height < 8 {
            frame.render_widget("q quit | Need 34x8", area);
            return;
        }
        let [alert, body, footer] = Layout::vertical([
            Constraint::Length(u16::from(warning.is_some())),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(area);
        if let Some(message) = warning {
            frame.render_widget(message.red(), alert);
        }
        let can_clear = self.diff.is_none() && self.active_list == ListPane::Repositories;
        if !self.filter.draw_footer(frame, footer, can_clear) {
            self.draw_keys(frame, footer);
        }
        let Some(&index) = repos.get(self.selected) else {
            let message = if !all.is_empty() {
                "No matching repositories"
            } else if self.snapshot.errors.is_empty() {
                "No repositories found. Check the roots and --depth, or press r to rescan."
            } else {
                "Repository list unavailable. Press r to retry."
            };
            frame.render_widget(
                Paragraph::new(message)
                    .block(panel("─Repositories", true))
                    .wrap(Wrap { trim: true }),
                body,
            );
            self.filter.draw_menu(frame);
            return;
        };
        let repo = &all[index];
        let diff_focused = self.diff.as_ref().is_some_and(|diff| diff.focused);
        let repos_focused = !diff_focused && self.active_list == ListPane::Repositories;
        let files_focused = !diff_focused && self.active_list == ListPane::Files;
        let layout = match (self.wide_available, self.layout) {
            (false, _) => PaneLayout::Compact,
            (true, _) if self.repositories_collapsed && self.log_collapsed => PaneLayout::Compact,
            (true, PaneLayout::Split) if self.repositories_collapsed => PaneLayout::Compact,
            (true, PaneLayout::Wide) if self.log_collapsed => PaneLayout::Split,
            (_, layout) => layout,
        };
        let (repo_area, details, main) = if layout == PaneLayout::Split {
            let history = if self.log_collapsed {
                Constraint::Length(3)
            } else {
                Constraint::Fill(1)
            };
            let [top, main] = Layout::vertical([Constraint::Fill(1), history]).areas(body);
            let [list, files] = Layout::horizontal([Constraint::Fill(1), Constraint::Fill(2)])
                .spacing(1)
                .areas(top);
            (list, files, main)
        } else if layout == PaneLayout::Wide {
            let [sidebar, main] = Layout::horizontal([
                Constraint::Length((body.width / 3).max(36)),
                Constraint::Min(0),
            ])
            .spacing(1)
            .areas(body);
            let [list, files] = if self.repositories_collapsed {
                Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).areas(sidebar)
            } else {
                let max_files = repos
                    .iter()
                    .map(|&i| &all[i])
                    .filter(|repo| matches!(state(repo), State::Dirty))
                    .map(|repo| file_count(repo.summary.status.as_ref().unwrap()))
                    .max()
                    .unwrap_or_default();
                sidebar_areas(sidebar, max_files, repos.len())
            };
            (list, files, main)
        } else {
            let main_height = match body.height {
                6 => 2,
                7..=11 => 3,
                _ if self.log_collapsed => 3,
                height => (height / 2).min(height - 8),
            };
            let [top, main] =
                Layout::vertical([Constraint::Min(0), Constraint::Length(main_height)]).areas(body);
            let limit = if self.repositories_collapsed {
                3
            } else {
                repos.len() + 2
            };
            let list_height = usize::from(top.height / 2).min(limit) as u16;
            let [list, details] =
                Layout::vertical([Constraint::Length(list_height), Constraint::Min(0)]).areas(top);
            (list, details, main)
        };
        let repositories =
            panel("─[1]─Repositories", repos_focused).borders(pane_borders(repo_area));
        draw_files(
            frame,
            details,
            repo,
            &mut self.files,
            files_focused,
            layout != PaneLayout::Compact,
        );
        if let Some(diff) = &mut self.diff {
            let (kind, path) = file_at(repo, self.files.selected).unwrap();
            diff.draw(frame, main, kind, path);
        } else {
            self.log.draw(
                frame,
                main,
                repo,
                all,
                &self.agents,
                self.active_list == ListPane::History,
                self.log_collapsed,
            );
        }
        self.mouse_areas.main = main;
        self.mouse_areas.repositories = repo_area;
        let list = repositories.inner(repo_area);
        let rows = repos.len().min(usize::from(list.height));
        // Keep the clicked row under the pointer instead of recentring the list.
        let anchor = self.clicked_row.unwrap_or(rows / 2).min(rows - 1);
        let start = self.selected.saturating_sub(anchor).min(repos.len() - rows);
        frame.render_widget(repositories, repo_area);
        draw_list_indicators(frame, repo_area, list, start, self.selected, repos.len());
        for (pane, collapsed) in [
            (repo_area, self.repositories_collapsed),
            (main, self.log_collapsed),
        ] {
            frame.render_widget(if collapsed { "[+]" } else { "[-]" }, indicator_area(pane));
        }
        self.mouse_areas.rows = Rect {
            height: rows as u16,
            ..list
        };
        self.mouse_areas.first = start;
        self.mouse_areas.details = details;
        let now = Instant::now();
        let page = &repos[start..start + rows];
        let show_age = page.iter().any(|&i| activity_age(&all[i], now).is_some());
        for (i, &index) in page.iter().enumerate() {
            let mut row = Rect::new(list.x, list.y + i as u16, list.width, 1);
            let age = activity_age(&all[index], now);
            if show_age {
                if let Some(seconds) = age {
                    frame.render_widget(Line::from(activity_label(seconds)).right_aligned(), row);
                }
                row.width -= 4;
            }
            if let Some(agent) = self.agents.label(&all[index].path) {
                let width = (agent.width() as u16).min(row.width.saturating_sub(12));
                let badge = Rect::new(row.right() - width, row.y, width, 1);
                frame.render_widget(agent, badge);
                row.width -= width + 1;
            }
            draw_repository(
                frame,
                row,
                &all[index],
                start + i == self.selected,
                multiple,
                age,
            );
            if self.filter.unseen(&all[index]) {
                let x = row.x + u16::from(start + i == self.selected);
                frame.render_widget("●".light_blue().bold(), Rect::new(x, row.y, 1, 1));
            }
        }
        self.filter.draw_menu(frame);
    }

    fn draw_keys(&self, frame: &mut Frame, footer: Rect) {
        let diff_focused = self.diff.as_ref().is_some_and(|diff| diff.focused);
        let show_lazygit = self.lazygit_path().is_some();
        let key_width = footer.width - if show_lazygit { 11 } else { 0 };
        let keys = if self.visible.is_empty() {
            " r refresh  q quit"
        } else if !diff_focused
            && ((self.log_collapsed && self.active_list == ListPane::History)
                || (self.repositories_collapsed && self.active_list == ListPane::Repositories))
        {
            " Tab focus  + expand  r refresh  q"
        } else if self.log_collapsed {
            " Tab focus  j/k move  3+ expand Log"
        } else if diff_focused && footer.width >= 64 {
            " Tab focus  j/k scroll  PgUp/PgDn  ←/→ pan  [] file  Esc close"
        } else if diff_focused {
            "Tab focus j/k scroll ←→ Esc close"
        } else if self.diff.is_some() && footer.width >= 58 {
            " Tab focus  j/k move  [] file  Enter diff  Esc close"
        } else if self.diff.is_some() {
            "Tab focus j/k move [] file Esc"
        } else if self.active_list == ListPane::History && self.log.selected_agent().is_some() {
            if key_width >= 56 {
                " j/k select  Enter/G jump to Rex  [] tabs  Esc repos  q"
            } else {
                "j/k select  G jump  q"
            }
        } else if self.active_list == ListPane::History && footer.width >= 63 {
            " Tab focus  [/] switch tab  Esc repositories  r refresh  q quit"
        } else if self.active_list == ListPane::History {
            "Tab focus  [/] switch tab  r  q"
        } else if self.active_list == ListPane::Repositories {
            if key_width >= 85
                && self
                    .selected_repo()
                    .is_some_and(|r| self.agents.contains(&r.path))
            {
                " G agent  / search  f filter  n/N unseen  A attention  Tab focus  j/k move  r  q"
            } else if key_width >= 85 {
                " / search  f filter  n/N unseen  A attention  Tab focus  j/k move  r refresh  q quit"
            } else if key_width >= 65 {
                "/ search  f filter  n/N unseen  A attention  Tab  j/k  r  q quit"
            } else if key_width >= 60 {
                "/ search  f filter  n/N unseen  Tab  j/k  r refresh  q quit"
            } else if key_width >= 34 {
                "/ search  f filter  Tab  j/k  r  q"
            } else {
                "/ search  f filter  q"
            }
        } else if key_width >= 72 {
            " Tab focus  j/k move  [/] file  Enter/click diff  r refresh  q quit"
        } else if key_width >= 50 {
            " Tab focus  j/k move  [] file  Enter diff  r  q"
        } else {
            "Tab focus j/k move Enter diff r q"
        };
        let mut keys = Line::from(keys);
        if show_lazygit {
            if keys.width() > usize::from(key_width) {
                keys = Line::from(if diff_focused {
                    "j/k scroll  Esc close"
                } else if self.active_list == ListPane::History {
                    "Tab  [] tabs  q"
                } else {
                    "Tab  j/k  Enter diff  q"
                });
            }
            keys.push_span("  g LazyGit");
        }
        if self.wide_available && keys.width() + 10 <= usize::from(footer.width) {
            keys.push_span("  l layout");
        }
        let show_name = usize::from(footer.width) >= keys.width() + 13;
        frame.render_widget(keys.light_blue().bold(), footer);
        if show_name {
            frame.render_widget(
                Line::from("fleet-dash ".green().bold()).right_aligned(),
                footer,
            );
        }
    }
}

fn indicator_area(pane: Rect) -> Rect {
    Rect::new(pane.right().saturating_sub(4), pane.y, 3, 1)
}

fn pane_borders(area: Rect) -> Borders {
    if area.height < 3 {
        Borders::TOP | Borders::LEFT | Borders::RIGHT
    } else {
        Borders::ALL
    }
}

fn panel<'a>(title: impl Into<Line<'a>>, focused: bool) -> Block<'a> {
    let style = if focused {
        Style::new().green().bold()
    } else {
        Style::default()
    };
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style)
        .title_style(style)
        .title(title.into())
}

fn draw_list_indicators(
    frame: &mut Frame,
    area: Rect,
    rows: Rect,
    first: usize,
    selected: usize,
    total: usize,
) {
    draw_scrollbar(frame, rows, first, total);
    let position = format!("{} of {total}", selected + 1);
    // Short panes share their bottom edge with the next pane's title.
    let y = if area.height < 3 {
        area.y
    } else {
        area.bottom() - 1
    };
    let right = if area.height < 3 { 5 } else { 2 };
    let footer = Rect::new(area.x + 2, y, area.width - 2 - right, 1);
    frame.render_widget(Line::from(position).right_aligned(), footer);
}

fn draw_scrollbar(frame: &mut Frame, rows: Rect, first: usize, total: usize) {
    let height = usize::from(rows.height);
    if height < 2 || height >= total {
        return;
    }
    let thumb = 1 + height * (height - 1) / total;
    let travel = height - thumb;
    let last = total - height;
    // Reserve the bottom position for the final page, as in LazyGit.
    let start = if first == last {
        travel
    } else {
        (first * (travel - 1)).div_ceil(last)
    };
    let top = rows.y + start as u16;
    for y in top..top + thumb as u16 {
        frame.buffer_mut()[(rows.right(), y)].set_symbol("▐");
    }
}

fn file_count(status: &Status) -> usize {
    status.staged.len() + status.unstaged.len() + status.untracked.len()
}

fn sidebar_areas(area: Rect, max_files: usize, repos: usize) -> [Rect; 2] {
    // Size Files for the fleet so selecting a different repo does not move the rows.
    let extra = usize::from(area.height - 6);
    let spare = extra.saturating_sub(repos.saturating_sub(1));
    let files = max_files.saturating_sub(1).min(spare.max(extra / 2));
    let files = (files + 2).min(extra.saturating_sub(1).max(files)) as u16;
    Layout::vertical([Constraint::Min(3), Constraint::Length(3 + files)]).areas(area)
}

fn branch(repo: &MonitoredRepository) -> Cow<'_, str> {
    match &repo.summary.head {
        Ok(Head::Branch(name)) => name.as_str().into(),
        Ok(Head::Detached(id)) => format!("detached {:.7}", id).into(),
        Err(_) => "unknown".into(),
    }
}

fn sync(repo: &MonitoredRepository) -> String {
    match &repo.summary.upstream {
        Ok(Some(up)) if up.ahead == 0 && up.behind == 0 => "synced".into(),
        Ok(Some(up)) => format!("↑{} ↓{}", up.ahead, up.behind),
        Ok(None) => "none".into(),
        Err(_) => "unknown".into(),
    }
}

const DAY: u64 = 24 * 60 * 60;

fn activity_age(repo: &MonitoredRepository, now: Instant) -> Option<u64> {
    let seconds = now.duration_since(repo.last_change?).as_secs();
    (!repo.stale && seconds < DAY).then_some(seconds)
}

fn activity_label(seconds: u64) -> Span<'static> {
    match seconds {
        0..=1 => "now".light_cyan().bold(),
        2..=4 => "now".cyan(),
        5..=59 => format!("{seconds}s").dark_gray(),
        60..=3599 => format!("{}m", seconds / 60).dark_gray(),
        _ => format!("{}h", seconds / 3600).dark_gray(),
    }
}

fn draw_repository(
    frame: &mut Frame,
    area: Rect,
    repo: &MonitoredRepository,
    selected: bool,
    multiple: bool,
    age: Option<u64>,
) {
    let path = if repo.id.relative_path.as_os_str().is_empty() {
        repo.path.file_name().unwrap_or(repo.path.as_os_str())
    } else {
        repo.id.relative_path.as_os_str()
    };
    let mut name = Line::from(path.to_string_lossy());
    if multiple {
        name.spans.insert(0, format!("{}:", repo.id.root_id).cyan());
    }
    if selected {
        name = name.bold().white();
    }
    name = match age {
        Some(0..=1) => name.light_cyan().bold(),
        Some(2..=4) => name.cyan(),
        _ => name,
    };
    let name_width = name.width().min(usize::from(area.width / 2)) as u16;
    let label = Rect::new(area.x + 2, area.y, name_width, 1);
    if selected {
        frame.render_widget("›".light_green().bold(), area);
    }
    frame.render_widget(name, label);
    let tree = match state(repo) {
        State::Stale => "-".gray(),
        State::Dirty => "*".yellow(),
        State::Clean => "●".green(),
    };
    frame.render_widget(Line::from(tree).right_aligned(), area);
    let mut details = Rect::new(
        label.right() + 1,
        area.y,
        area.right() - label.right() - 3,
        1,
    );
    if !matches!(repo.summary.upstream, Ok(None)) {
        let upstream = divergence(repo);
        let width = upstream.width() as u16;
        frame.render_widget(Line::from(upstream).right_aligned(), details);
        details.width = details.width.saturating_sub(width + 1);
    }
    let info = Line::from(vec!["→ ".into(), Span::raw(branch(repo)).cyan()]);
    frame.render_widget(info, details);
}

fn divergence(repo: &MonitoredRepository) -> Span<'static> {
    match &repo.summary.upstream {
        Ok(Some(up)) if up.ahead == 0 && up.behind == 0 => "↑0 ↓0".green(),
        Ok(Some(_)) => sync(repo).yellow(),
        Ok(None) => "none".dark_gray(),
        Err(_) => "unknown".red(),
    }
}

fn file_counts(status: &Status) -> Vec<Span<'static>> {
    vec![
        format!("{} staged  ", status.staged.len()).green(),
        format!("{} unstaged  ", status.unstaged.len()).yellow(),
        format!("{} untracked", status.untracked.len()).magenta(),
    ]
}

fn draw_files(
    frame: &mut Frame,
    area: Rect,
    repo: &MonitoredRepository,
    list: &mut FileList,
    focused: bool,
    wide: bool,
) {
    let block = panel("─[2]─Files", focused).borders(pane_borders(area));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if repo.stale {
        let error = repo.error.as_deref().unwrap_or("status unavailable");
        let message = Paragraph::new(format!("Stale: {error}").red());
        frame.render_widget(
            if wide {
                message
            } else {
                message.wrap(Wrap { trim: true })
            },
            inner,
        );
        return;
    }
    let Ok(status) = &repo.summary.status else {
        frame.render_widget("Status unavailable".red(), inner);
        return;
    };
    let [info, mut files] = Layout::vertical([
        Constraint::Length(u16::from(inner.height > 1)),
        Constraint::Min(0),
    ])
    .areas(inner);
    let mut summary = Line::from(file_counts(status));
    if !wide {
        if let Ok(count) = repo.summary.stash_count {
            let stashes = format!("  {count} stashes");
            if summary.width() + stashes.len() <= usize::from(info.width) {
                summary.push_span(stashes);
            }
        }
    }
    frame.render_widget(summary, info);
    if wide && status.is_clean() {
        return frame.render_widget("Working tree clean".dark_gray(), files);
    }
    let metadata_rows = files.height.saturating_sub(u16::from(!status.is_clean()));
    if !wide && metadata_rows > 0 && (area.width < 52 || status.is_clean()) {
        let tracking = match &repo.summary.upstream {
            Ok(Some(up)) => up
                .reference
                .strip_prefix("refs/remotes/")
                .unwrap_or(&up.reference),
            _ => "upstream",
        };
        let tracking = format!("{} · {tracking}: {}", branch(repo), sync(repo));
        frame.render_widget(tracking, files);
        files.y += 1;
        files.height -= 1;
    }
    if !status.is_clean() {
        draw_file_rows(frame, area, files, status, list);
    }
}

fn draw_file_rows(frame: &mut Frame, area: Rect, rows: Rect, status: &Status, list: &mut FileList) {
    let count = file_count(status);
    let limit = usize::from(rows.height);
    list.selected = list.selected.min(count.saturating_sub(1));
    list.offset = list
        .offset
        .max((list.selected + 1).saturating_sub(limit))
        .min(list.selected)
        .min(count.saturating_sub(limit));
    list.rows = Rect {
        height: count.min(limit) as u16,
        ..rows
    };
    draw_list_indicators(frame, area, rows, list.offset, list.selected, count);
    for (i, (kind, path)) in files(status).skip(list.offset).take(limit).enumerate() {
        let selected = list.offset + i == list.selected;
        let marker = if selected {
            "› ".light_green()
        } else {
            "  ".into()
        };
        let line = Line::from(vec![
            marker,
            kind.label(),
            "  ".into(),
            path.to_string_lossy().into(),
        ]);
        let row = Rect::new(rows.x, rows.y + i as u16, rows.width, 1);
        frame.render_widget(if selected { line.bold() } else { line }, row);
    }
}

#[cfg(test)]
mod tests;
