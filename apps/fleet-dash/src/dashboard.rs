mod diff;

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
    widgets::{Cell, Paragraph, Row, Table, Wrap},
};

#[derive(Default)]
pub(super) struct Dashboard {
    snapshot: MonitorSnapshot,
    selected: usize,
    files: FileList,
    diff: Option<DiffView>,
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
        }
    }

    fn scroll_files(&mut self, delta: isize) {
        self.files.selected = self.files.selected.saturating_add_signed(delta);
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

    pub(super) fn loading_diff(&self) -> bool {
        self.diff.as_ref().is_some_and(DiffView::pending)
    }

    pub(super) fn key(&mut self, key: KeyCode) -> bool {
        if let Some(diff) = &mut self.diff {
            if key == KeyCode::Esc {
                self.diff = None;
                return true;
            }
            return diff.key(key);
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
        if let Some(diff) = &mut self.diff {
            match event.kind {
                MouseEventKind::ScrollUp => diff.scroll(-1),
                MouseEventKind::ScrollDown => diff.scroll(1),
                _ => return false,
            }
            return true;
        }
        let rows = self.mouse_areas.rows;
        let delta = match event.kind {
            MouseEventKind::Down(MouseButton::Left) if self.files.rows.contains(pos) => {
                self.files.selected = self.files.offset + usize::from(event.row - self.files.rows.y);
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
        } else {
            return false;
        }
        true
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, multiple: bool) {
        self.mouse_areas = MouseAreas::default();
        self.files.rows = Rect::default();
        let area = frame.area();
        if area.width < 34 || area.height < 8 {
            frame.render_widget("q quit | Need 34x8", area);
            return;
        }
        let repos = &self.snapshot.repositories;
        if let Some(diff) = &mut self.diff {
            let (kind, path) = file_at(&repos[self.selected], self.files.selected).unwrap();
            diff.draw(frame, kind, path);
            return;
        }
        let dirty = repos.iter().filter(|r| state(r) == State::Dirty).count();
        let stale = repos.iter().filter(|r| state(r) == State::Stale).count();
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
        let [header, alert, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(u16::from(warning.is_some())),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(area);
        let title = Line::from(vec![
            " fleet-dash ".cyan().bold().reversed(),
            format!(" {}", repos.len()).bold(),
            if area.width >= 38 { " repos  " } else { " · " }.into(),
            format!("{dirty} dirty ").yellow(),
            format!("{stale} stale").fg(if stale > 0 { Color::Red } else { Color::Gray }),
        ]);
        frame.render_widget(title, header);
        if let Some(message) = warning {
            frame.render_widget(message.red(), alert);
        }
        let keys = if area.width >= 72 {
            " j/k repo   [/] file   Enter or click: diff   r refresh   q quit"
        } else if area.width >= 50 {
            " j/k repo  [] file  Enter diff  r refresh  q quit"
        } else {
            "j/k repo [] file Enter diff r q"
        };
        frame.render_widget(keys.cyan(), footer);
        let Some(repo) = repos.get(self.selected) else {
            let message = if self.snapshot.errors.is_empty() {
                "No repositories found. Check the roots and --depth, or press r to rescan."
            } else {
                "Repository list unavailable. Press r to retry."
            };
            frame.render_widget(Paragraph::new(message).wrap(Wrap { trim: true }), body);
            return;
        };

        let rows = repos.len().min(usize::from(body.height / 2 - 1));
        // Keep the clicked row under the pointer instead of recentring the list.
        let anchor = self.clicked_row.unwrap_or(rows / 2).min(rows - 1);
        let start = self.selected.saturating_sub(anchor).min(repos.len() - rows);
        let [list, details] =
            Layout::vertical([Constraint::Length(rows as u16 + 1), Constraint::Min(0)]).areas(body);
        self.mouse_areas = MouseAreas {
            rows: Rect::new(list.x, list.y + 1, list.width, rows as u16),
            first: start,
            details,
        };
        let visible = &repos[start..start + rows];
        draw_table(frame, list, visible, self.selected - start, multiple);
        draw_details(frame, details, repo, &mut self.files);
    }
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

fn draw_table(
    frame: &mut Frame,
    area: Rect,
    repos: &[MonitoredRepository],
    selected: usize,
    multiple: bool,
) {
    let mut widths = vec![
        Constraint::Fill(3),
        Constraint::Length(5),
        Constraint::Fill(2),
    ];
    let mut labels = vec!["  Repository", "Tree", "Branch"];
    if area.width >= 52 {
        widths.push(Constraint::Length(11));
        labels.push("Upstream");
    }
    if area.width >= 82 {
        widths.push(Constraint::Fill(4));
        labels.push("Latest commit");
    }
    let rows = repos.iter().enumerate().map(|(i, repo)| {
        let path = if repo.id.relative_path.as_os_str().is_empty() {
            repo.path.file_name().unwrap_or(repo.path.as_os_str())
        } else {
            repo.id.relative_path.as_os_str()
        };
        let mut name = if i == selected { "› " } else { "  " }.to_owned();
        if multiple {
            name.push_str(&repo.id.root_id);
            name.push(':');
        }
        name.push_str(&path.to_string_lossy());
        let tree = match state(repo) {
            State::Stale => "stale".red(),
            State::Dirty => "dirty".yellow(),
            State::OutOfSync | State::Clean => "clean".green(),
        };
        let mut cells = vec![
            Cell::from(name),
            Cell::from(tree),
            Cell::from(Span::raw(branch(repo))),
        ];
        if area.width >= 52 {
            cells.push(Cell::from(sync(repo)));
        }
        if area.width >= 82 {
            let subject = match &repo.summary.latest_commit {
                Ok(Some(commit)) => &commit.subject,
                Ok(None) => "No commits",
                Err(_) => "Unknown",
            };
            cells.push(Cell::from(subject));
        }
        let row = Row::new(cells);
        if i == selected {
            row.bold().reversed()
        } else {
            row
        }
    });
    let table = Table::new(rows, widths).header(Row::new(labels).cyan().bold());
    frame.render_widget(table, area);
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
    let mut summary = vec![
        format!("{} staged  ", status.staged.len()).green(),
        format!("{} unstaged  ", status.unstaged.len()).yellow(),
        format!("{} untracked", status.untracked.len()).magenta(),
    ];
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
    let count = status.staged.len() + status.unstaged.len() + status.untracked.len();
    let show_range = available > 1 && count > available;
    let limit = available - usize::from(show_range);
    list.selected = list.selected.min(count.saturating_sub(1));
    list.offset = list
        .offset
        .max((list.selected + 1).saturating_sub(limit))
        .min(list.selected)
        .min(count.saturating_sub(limit));
    for (i, (kind, path)) in files(status).skip(list.offset).take(limit).enumerate() {
        let line = Line::from(vec![kind.label(), "  ".into(), path.to_string_lossy().into()]);
        lines.push(if list.offset + i == list.selected {
            line.reversed()
        } else {
            line
        });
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
