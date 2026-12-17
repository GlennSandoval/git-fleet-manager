use std::{
    io,
    path::Path,
    thread::{self, JoinHandle},
};

use crossterm::event::KeyCode;
use fleet_core::{DiffKind, diff_path, diff_untracked_path};
use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    style::Stylize,
    text::Line,
    widgets::{Paragraph, Wrap},
};

use super::FileKind;

struct Patch {
    text: String,
    lines: usize,
}

impl Patch {
    fn read(root: &Path, kind: FileKind, path: &Path) -> io::Result<Self> {
        let bytes = match kind {
            FileKind::Staged => diff_path(root, DiffKind::Staged, path),
            FileKind::Unstaged => diff_path(root, DiffKind::Unstaged, path),
            FileKind::Untracked => diff_untracked_path(root, path),
        }?;
        let text = String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        let lines = text.lines().count();
        Ok(Self { text, lines })
    }
}

#[derive(Default)]
pub(super) struct DiffView {
    worker: Option<JoinHandle<io::Result<Patch>>>,
    patch: Option<io::Result<Patch>>,
    top: usize,
    left: u16,
    height: u16,
}

impl DiffView {
    pub(super) fn load(&mut self, root: &Path, kind: FileKind, path: &Path) {
        let root = root.to_owned();
        let path = path.to_owned();
        self.worker = Some(thread::spawn(move || Patch::read(&root, kind, &path)));
    }

    pub(super) fn pending(&self) -> bool {
        self.worker.is_some()
    }

    pub(super) fn finish(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.patch = Some(
                worker
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("Diff worker failed"))),
            );
        }
    }

    pub(super) fn scroll(&mut self, delta: isize) {
        self.top = self.top.saturating_add_signed(delta);
    }

    pub(super) fn key(&mut self, key: KeyCode) -> bool {
        match key {
            KeyCode::Up | KeyCode::Char('k') => self.scroll(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll(1),
            KeyCode::PageUp => self.scroll(-(self.height as isize)),
            KeyCode::PageDown => self.scroll(self.height as isize),
            KeyCode::Left => self.left = self.left.saturating_sub(8),
            KeyCode::Right => self.left = self.left.saturating_add(8),
            _ => return false,
        }
        true
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, kind: FileKind, path: &Path) {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            self.finish();
        }
        let [title, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        self.height = body.height;
        let heading = Line::from(vec![kind.label(), "  ".into(), path.to_string_lossy().into()]);
        frame.render_widget(heading.bold(), title);
        let keys = if footer.width >= 60 {
            " Esc back   j/k or wheel scroll   PgUp/PgDn page   ←/→ pan"
        } else {
            "Esc back  j/k scroll  ←/→ pan"
        };
        frame.render_widget(keys.cyan(), footer);
        match &self.patch {
            None => frame.render_widget("Loading diff…", body),
            Some(Err(error)) => frame.render_widget(
                Paragraph::new(format!("Diff unavailable: {error}").red()).wrap(Wrap { trim: false }),
                body,
            ),
            Some(Ok(patch)) if patch.text.is_empty() => {
                frame.render_widget("No changes to show.", body)
            }
            Some(Ok(patch)) => {
                let height = usize::from(body.height);
                self.top = self.top.min(patch.lines.saturating_sub(height));
                let lines: Vec<_> = patch
                    .text
                    .lines()
                    .skip(self.top)
                    .take(height)
                    .map(diff_line)
                    .collect();
                if self.left > 0 {
                    let width = lines.iter().map(Line::width).max().unwrap_or_default();
                    let limit = width.saturating_sub(usize::from(body.width));
                    self.left = self.left.min(u16::try_from(limit).unwrap_or(u16::MAX));
                }
                frame.render_widget(Paragraph::new(lines).scroll((0, self.left)), body);
            }
        }
    }
}

fn diff_line(text: &str) -> Line<'_> {
    let line = if text.contains(char::is_control) {
        let mut clean = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '\t' => clean.push_str("    "),
                c if c.is_control() => clean.extend(c.escape_default()),
                c => clean.push(c),
            }
        }
        Line::from(clean)
    } else {
        Line::from(text)
    };
    if text.starts_with('+') {
        line.green()
    } else if text.starts_with('-') {
        line.red()
    } else if text.starts_with("@@") {
        line.cyan()
    } else {
        line
    }
}
