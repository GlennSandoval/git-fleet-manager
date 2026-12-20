mod diff;
mod log;

use std::{borrow::Cow, path::Path, sync::Arc};

use crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
use diff::DiffView;
use fleet_core::{Head, Status};
use fleet_watch::{MonitorSnapshot, MonitoredRepository};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    style::{Color, Stylize},
    text::{Line, Span},
    widgets::{Block, Paragraph, Wrap},
};

#[derive(Default)]
pub(super) struct Dashboard {
    snapshot: MonitorSnapshot,
    selected: usize,
    files: FileList,
    diff: Option<DiffView>,
    log: log::Log,
    clicked_row: Option<usize>,
    mouse_areas: MouseAreas,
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
    rows: Rect,
    first: usize,
    details: Rect,
    diff: Rect,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Stale,
    Dirty,
    OutOfSync,
    Clean,
}

fn state(repo: &MonitoredRepository) -> State {
    match &repo.summary.status {
        Err(_) => State::Stale,
        _ if repo.stale => State::Stale,
        Ok(status) if !status.is_clean() => State::Dirty,
        _ => match &repo.summary.upstream {
            Ok(Some(up)) if up.ahead != 0 || up.behind != 0 => State::OutOfSync,
            _ => State::Clean,
        },
    }
}

impl Dashboard {
    pub(super) fn update(&mut self, mut snapshot: MonitorSnapshot) {
        let previous = self.snapshot.repositories.get(self.selected);
        let repos = &mut snapshot.repositories;
        repos.sort_by_key(state);
        let next = previous.and_then(|old| repos.iter().position(|repo| repo.id == old.id));
        if let (Some(old), Some(next)) = (previous, next) {
            self.selected = next;
            let repo = &repos[next];
            if repo.stale || !Arc::ptr_eq(&old.summary, &repo.summary) {
                let selected = file_at(old, self.files.selected).and_then(|file| {
                    let status = repo.summary.status.as_ref().ok()?;
                    files(status).enumerate().find(|(_, item)| *item == file)
                });
                if let Some((index, (kind, path))) = selected.filter(|_| !repo.stale) {
                    self.files.selected = index;
                    if let Some(diff) = &mut self.diff {
                        diff.load(&repo.path, kind, path);
                    }
                } else {
                    self.diff = None;
                }
            }
        } else {
            self.files = FileList::default();
            self.diff = None;
            self.clicked_row = None;
            self.selected = self.selected.min(repos.len().saturating_sub(1));
        }
        self.snapshot = snapshot;
    }

    pub(super) fn move_by(&mut self, delta: isize) {
        let last = self.snapshot.repositories.len().saturating_sub(1);
        let next = self.selected.saturating_add_signed(delta).min(last);
        self.select(next, None);
    }

    fn select(&mut self, next: usize, clicked_row: Option<usize>) {
        if next != self.selected {
            self.selected = next;
            self.clicked_row = clicked_row;
            self.files = FileList::default();
            self.diff = None;
        }
    }

    fn scroll_files(&mut self, delta: isize) {
        let next = self.files.selected.saturating_add_signed(delta);
        let Some(repo) = self.snapshot.repositories.get(self.selected) else {
            return;
        };
        if next != self.files.selected && file_at(repo, next).is_some() {
            self.files.selected = next;
            if self.diff.is_some() {
                self.open_diff();
            }
        }
    }

    fn open_diff(&mut self) {
        let Some(repo) = self.snapshot.repositories.get(self.selected) else {
            return;
        };
        if let Some((kind, path)) = file_at(repo, self.files.selected) {
            let mut diff = DiffView::default();
            diff.load(&repo.path, kind, path);
            self.diff = Some(diff);
        }
    }

    pub(super) fn loading(&self) -> bool {
        self.diff.as_ref().is_some_and(DiffView::pending) || self.log.pending()
    }

    pub(super) fn key(&mut self, key: KeyCode) -> bool {
        if let Some(diff) = &mut self.diff {
            if key == KeyCode::Esc {
                self.diff = None;
                return true;
            }
            if !matches!(key, KeyCode::Char('[' | ']')) {
                return diff.key(key);
            }
        }
        match key {
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::Char('[') => self.scroll_files(-1),
            KeyCode::Char(']') => self.scroll_files(1),
            KeyCode::Enter => self.open_diff(),
            _ => return false,
        }
        true
    }

    pub(super) fn mouse(&mut self, event: MouseEvent) -> bool {
        let pos = Position::new(event.column, event.row);
        let rows = self.mouse_areas.rows;
        let delta = match event.kind {
            MouseEventKind::Down(MouseButton::Left) if self.files.rows.contains(pos) => {
                self.files.selected =
                    self.files.offset + usize::from(event.row - self.files.rows.y);
                self.open_diff();
                return true;
            }
            MouseEventKind::Down(MouseButton::Left) if rows.contains(pos) => {
                let row = usize::from(event.row - rows.y);
                self.select(self.mouse_areas.first + row, Some(row));
                return true;
            }
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::ScrollDown => 1,
            _ => return false,
        };
        if rows.contains(pos) {
            self.move_by(delta);
        } else if self.mouse_areas.details.contains(pos) {
            self.scroll_files(delta);
        } else if self.mouse_areas.diff.contains(pos) {
            if let Some(diff) = &mut self.diff {
                diff.scroll(delta);
            }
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
        if area.width < 34 || area.height < 8 {
            frame.render_widget("q quit | Need 34x8", area);
            return;
        }
        let repos = &self.snapshot.repositories;
        let (mut dirty, mut stale, mut max_files) = (0, 0, 0);
        for repo in repos {
            match state(repo) {
                State::Dirty => {
                    dirty += 1;
                    let status = repo.summary.status.as_ref().unwrap();
                    max_files = max_files.max(file_count(status));
                }
                State::Stale => stale += 1,
                _ => {}
            }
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
            });
        let [alert, body, footer] = Layout::vertical([
            Constraint::Length(u16::from(warning.is_some())),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(area);
        if let Some(message) = warning {
            frame.render_widget(message.red(), alert);
        }
        let keys = if self.diff.is_some() && area.width >= 64 {
            " Esc close   [] file   j/k or wheel scroll   PgUp/PgDn   ←/→ pan"
        } else if self.diff.is_some() {
            "Esc close  [] file  j/k scroll  ←→"
        } else if area.width >= 72 {
            " j/k repo   [/] file   Enter or click: diff   r refresh   q quit"
        } else if area.width >= 50 {
            " j/k repo  [] file  Enter diff  r refresh  q quit"
        } else {
            "j/k repo [] file Enter diff r q"
        };
        frame.render_widget(keys.light_blue().bold(), footer);
        if usize::from(footer.width) >= keys.len() + 13 {
            frame.render_widget(
                Line::from("fleet-dash ".green().bold()).right_aligned(),
                footer,
            );
        }
        let Some(repo) = repos.get(self.selected) else {
            let message = if self.snapshot.errors.is_empty() {
                "No repositories found. Check the roots and --depth, or press r to rescan."
            } else {
                "Repository list unavailable. Press r to retry."
            };
            frame.render_widget(
                Paragraph::new(message)
                    .block(panel(" Repositories ", true))
                    .wrap(Wrap { trim: true }),
                body,
            );
            return;
        };

        let counts = Line::from(vec![
            format!(" {dirty} dirty ").yellow(),
            format!("{stale} stale ").fg(if stale > 0 { Color::Red } else { Color::Gray }),
        ]);
        let focused = self.diff.is_none();
        let (list, details, diff_area) = if body.width >= 80 && body.height >= 14 {
            let [sidebar, main] = Layout::horizontal([
                Constraint::Length((body.width / 3).max(36)),
                Constraint::Min(0),
            ])
            .spacing(1)
            .areas(body);
            let [status, files, list, commit, stash] =
                sidebar_areas(sidebar, max_files, repos.len());
            draw_status(frame, status, repo);
            draw_commit(frame, commit, stash, repo);
            draw_files(frame, files, repo, &mut self.files);
            let block = panel(" Repositories ", focused)
                .title_top(counts.right_aligned())
                .title_bottom(
                    Line::from(format!(" {} of {} ", self.selected + 1, repos.len()))
                        .right_aligned(),
                );
            let rows = block.inner(list);
            frame.render_widget(block, list);
            if focused {
                self.log.draw(frame, main, repo);
            }
            (rows, files, main)
        } else {
            let [header, body] =
                Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(body);
            frame.render_widget(
                format!(" {} repos", repos.len()).light_green().bold(),
                header,
            );
            frame.render_widget(counts.right_aligned(), header);
            let diff_height = if focused { 0 } else { body.height.div_ceil(2) };
            let [top, diff] =
                Layout::vertical([Constraint::Min(0), Constraint::Length(diff_height)]).areas(body);
            let rows = repos.len().min(usize::from((top.height / 2).max(2) - 1));
            let [title, list, details] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(rows as u16),
                Constraint::Min(0),
            ])
            .areas(top);
            frame.render_widget(
                panel(" Repositories ", focused).borders(ratatui::widgets::Borders::TOP),
                title,
            );
            draw_details(frame, details, repo, &mut self.files);
            (list, details, diff)
        };
        if let Some(diff) = &mut self.diff {
            let (kind, path) = file_at(repo, self.files.selected).unwrap();
            diff.draw(frame, diff_area, kind, path);
            self.mouse_areas.diff = diff_area;
        }
        let rows = repos.len().min(usize::from(list.height));
        // Keep the clicked row under the pointer instead of recentring the list.
        let anchor = self.clicked_row.unwrap_or(rows / 2).min(rows - 1);
        let start = self.selected.saturating_sub(anchor).min(repos.len() - rows);
        self.mouse_areas.rows = Rect {
            height: rows as u16,
            ..list
        };
        self.mouse_areas.first = start;
        self.mouse_areas.details = details;
        for (i, repo) in repos[start..start + rows].iter().enumerate() {
            let row = Rect::new(list.x, list.y + i as u16, list.width, 1);
            draw_repository(frame, row, repo, start + i == self.selected, multiple);
        }
    }
}

fn panel<'a>(title: &'static str, focused: bool) -> Block<'a> {
    let colour = if focused {
        Color::LightGreen
    } else {
        Color::DarkGray
    };
    Block::bordered()
        .border_style(colour)
        .title(title.fg(colour).bold())
}

fn file_count(status: &Status) -> usize {
    status.staged.len() + status.unstaged.len() + status.untracked.len()
}

fn sidebar_areas(area: Rect, max_files: usize, repos: usize) -> [Rect; 5] {
    let stash = if area.height >= 18 { 3 } else { 0 };
    // Size Files for the fleet so selecting a different repo does not move the rows.
    let extra = usize::from(area.height - 12 - stash);
    let spare = extra.saturating_sub(repos.saturating_sub(1));
    let files = max_files.saturating_sub(1).min(spare.max(extra / 2)) as u16;
    Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(3 + files),
        Constraint::Min(3),
        Constraint::Length(3),
        Constraint::Length(stash),
    ])
    .areas(area)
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

fn draw_repository(
    frame: &mut Frame,
    area: Rect,
    repo: &MonitoredRepository,
    selected: bool,
    multiple: bool,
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
    let name_width = name.width().min(usize::from(area.width / 2)) as u16;
    let label = Rect::new(area.x + 2, area.y, name_width, 1);
    if selected {
        frame.render_widget("›".light_green().bold(), area);
    }
    frame.render_widget(name, label);
    let tree = match state(repo) {
        State::Stale => "stale".red(),
        State::Dirty => "dirty".yellow(),
        State::OutOfSync | State::Clean => "clean".green(),
    };
    frame.render_widget(Line::from(tree).right_aligned(), area);
    let details = Rect::new(
        label.right() + 1,
        area.y,
        area.right() - label.right() - 7,
        1,
    );
    let mut info = Line::default();
    if !matches!(repo.summary.upstream, Ok(None)) {
        info.push_span(divergence(repo));
        info.push_span(" ");
    }
    info.push_span(Span::raw(branch(repo)).cyan());
    if let Ok(Some(commit)) = &repo.summary.latest_commit {
        let subject = Span::raw(commit.subject.as_str());
        if info.width() + subject.width() < usize::from(details.width) {
            info.push_span(" ");
            info.push_span(subject);
        }
    }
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

fn draw_status(frame: &mut Frame, area: Rect, repo: &MonitoredRepository) {
    let mut line = Line::default();
    let tracking = match &repo.summary.upstream {
        Ok(Some(up)) => {
            line.push_span(divergence(repo));
            line.push_span(" ");
            let name = up
                .reference
                .strip_prefix("refs/remotes/")
                .unwrap_or(&up.reference);
            format!(" {name} ").cyan()
        }
        Ok(None) => " Upstream: none ".dark_gray(),
        Err(_) => " Upstream unavailable ".red(),
    };
    let block = panel(" Status ", false).title_bottom(Line::from(tracking).right_aligned());
    let name = repo.path.file_name().unwrap_or(repo.path.as_os_str());
    line.push_span(Span::raw(name.to_string_lossy()).bold());
    line.push_span(" → ");
    line.push_span(Span::raw(branch(repo)).light_green().bold());
    frame.render_widget(Paragraph::new(line).block(block), area);
}

fn draw_commit(frame: &mut Frame, area: Rect, stash: Rect, repo: &MonitoredRepository) {
    let line = match &repo.summary.latest_commit {
        Ok(Some(c)) => Line::from(vec![
            format!("{:.8} ", c.id).green(),
            c.subject.as_str().into(),
        ]),
        Ok(None) => Line::from("No commits yet").dark_gray(),
        Err(_) => Line::from("Commit unavailable").red(),
    };
    let count = match repo.summary.stash_count {
        Ok(0) => "No stashes".dark_gray(),
        Ok(1) => "1 stash".cyan(),
        Ok(n) => format!("{n} stashes").cyan(),
        Err(_) => "Stash unavailable".red(),
    };
    let mut block = panel(" Latest commit ", false);
    if stash.is_empty() {
        block = block.title_bottom(Line::from(count).right_aligned());
    } else {
        frame.render_widget(Paragraph::new(count).block(panel(" Stash ", false)), stash);
    }
    frame.render_widget(Paragraph::new(line).block(block), area);
}

fn file_counts(status: &Status) -> Vec<Span<'static>> {
    vec![
        format!("{} staged  ", status.staged.len()).green(),
        format!("{} unstaged  ", status.unstaged.len()).yellow(),
        format!("{} untracked", status.untracked.len()).magenta(),
    ]
}

fn draw_files(frame: &mut Frame, area: Rect, repo: &MonitoredRepository, list: &mut FileList) {
    let mut block = panel(" Files ", false);
    let inner = block.inner(area);
    let content = match &repo.summary.status {
        _ if repo.stale => Paragraph::new(
            format!(
                "Stale: {}",
                repo.error.as_deref().unwrap_or("status unavailable")
            )
            .red(),
        ),
        Err(_) => Paragraph::new("Status unavailable".red()),
        Ok(status) => {
            block = block.title_bottom(Line::from(file_counts(status)).right_aligned());
            if status.is_clean() {
                Paragraph::new("Working tree clean".dark_gray())
            } else {
                let mut lines = Vec::new();
                let visible = append_files(&mut lines, status, list, usize::from(inner.height));
                list.rows = Rect {
                    height: visible as u16,
                    ..inner
                };
                Paragraph::new(lines)
            }
        }
    };
    frame.render_widget(content.block(block), area);
}

fn draw_details(frame: &mut Frame, area: Rect, repo: &MonitoredRepository, list: &mut FileList) {
    let [path, info, files] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);
    let mut location = Line::from(format!("─ {}", repo.path.display()))
        .cyan()
        .bold();
    if location.width() > usize::from(path.width) {
        location = location.right_aligned();
    }
    frame.render_widget(location, path);
    if let Some(error) = &repo.error {
        let message = format!("Stale: {error}");
        frame.render_widget(
            Paragraph::new(message.red()).wrap(Wrap { trim: true }),
            info.union(files),
        );
        return;
    }
    let Ok(status) = &repo.summary.status else {
        frame.render_widget("Status unavailable".red(), info);
        return;
    };
    let mut summary = file_counts(status);
    if let Ok(count) = repo.summary.stash_count {
        let stashes = format!("  {count} stashes");
        if summary.iter().map(Span::width).sum::<usize>() + stashes.len() <= usize::from(info.width)
        {
            summary.push(stashes.into());
        }
    }
    frame.render_widget(Line::from(summary), info);
    let mut lines = Vec::new();
    let height = usize::from(files.height);
    let metadata_rows = height.saturating_sub(usize::from(!status.is_clean()));
    if metadata_rows > 0 && (area.width < 52 || status.is_clean()) {
        let tracking = match &repo.summary.upstream {
            Ok(Some(up)) => up
                .reference
                .strip_prefix("refs/remotes/")
                .unwrap_or(&up.reference),
            _ => "upstream",
        };
        lines.push(Line::from(format!(
            "{} · {tracking}: {}",
            branch(repo),
            sync(repo)
        )));
    }
    if lines.len() < metadata_rows && (area.width < 82 || status.is_clean()) {
        match &repo.summary.latest_commit {
            Ok(Some(c)) => lines.push(Line::from(format!("{:.7} {}", c.id, c.subject)).dim()),
            Ok(None) => lines.push(Line::from("No commits yet").dim()),
            Err(_) => lines.push(Line::from("Commit unavailable").red()),
        }
    }
    let first = files.y + lines.len() as u16;
    let available = height - lines.len();
    let visible = append_files(&mut lines, status, list, available);
    list.rows = Rect::new(files.x, first, files.width, visible as u16);
    frame.render_widget(Paragraph::new(lines), files);
}

fn append_files<'a>(
    lines: &mut Vec<Line<'a>>,
    status: &'a Status,
    list: &mut FileList,
    available: usize,
) -> usize {
    let count = file_count(status);
    let show_range = available > 1 && count > available;
    let limit = available - usize::from(show_range);
    list.selected = list.selected.min(count.saturating_sub(1));
    list.offset = list
        .offset
        .max((list.selected + 1).saturating_sub(limit))
        .min(list.selected)
        .min(count.saturating_sub(limit));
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
        lines.push(if selected { line.bold() } else { line });
    }
    if show_range {
        lines.push(
            Line::from(format!(
                "[ / ]  {}–{} of {count}",
                list.offset + 1,
                list.offset + limit
            ))
            .dim(),
        );
    }
    count.min(limit)
}

#[cfg(test)]
mod tests;
