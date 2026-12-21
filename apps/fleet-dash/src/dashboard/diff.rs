use std::{
    io,
    path::Path,
    process::Command,
    thread::{self, JoinHandle},
};

use crossterm::event::KeyCode;
use fleet_core::{DiffKind, diff_path, diff_untracked_path, external_diff_path};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style, Stylize},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use super::FileKind;

pub(super) fn has_difftastic() -> bool {
    Command::new("difft")
        .arg("-V")
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout)
                    .split_whitespace()
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case("difftastic"))
        })
}

struct Patch {
    difftastic: bool,
    text: String,
    lines: usize,
}

impl Patch {
    fn read(root: &Path, kind: FileKind, path: &Path, difftastic: bool) -> io::Result<Self> {
        let kind = match kind {
            FileKind::Staged => Some(DiffKind::Staged),
            FileKind::Unstaged => Some(DiffKind::Unstaged),
            FileKind::Untracked => None,
        };
        let git = || match kind {
            Some(kind) => diff_path(root, kind, path),
            None => diff_untracked_path(root, path),
        };
        let rendered = difftastic
            .then(|| external_diff_path(root, kind, path, "difft --display inline --color always"))
            .and_then(Result::ok);
        let difftastic = rendered.is_some();
        let bytes = match rendered {
            Some(bytes) => bytes,
            None => git()?,
        };
        let text = String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        let lines = text.lines().count();
        Ok(Self {
            difftastic,
            text,
            lines,
        })
    }
}

#[derive(Default)]
pub(super) struct DiffView {
    pub(super) focused: bool,
    worker: Option<JoinHandle<io::Result<Patch>>>,
    patch: Option<io::Result<Patch>>,
    top: usize,
    left: u16,
    height: u16,
}

impl DiffView {
    pub(super) fn load(&mut self, root: &Path, kind: FileKind, path: &Path, difftastic: bool) {
        let root = root.to_owned();
        let path = path.to_owned();
        self.worker = Some(thread::spawn(move || {
            Patch::read(&root, kind, &path, difftastic)
        }));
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

    pub(super) fn draw(&mut self, frame: &mut Frame, area: Rect, kind: FileKind, path: &Path) {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            self.finish();
        }
        let mut block = super::panel("─[3]─Diff", self.focused).title_top(Line::from(vec![
            " ".into(),
            kind.label(),
            " ".into(),
            path.to_string_lossy().into(),
            " ".into(),
        ]));
        block = block.borders(super::pane_borders(area));
        let body = block.inner(area);
        self.height = body.height;
        frame.render_widget(block, area);
        match &self.patch {
            None => frame.render_widget("Loading diff…", body),
            Some(Err(error)) => frame.render_widget(
                Paragraph::new(format!("Diff unavailable: {error}").red())
                    .wrap(Wrap { trim: false }),
                body,
            ),
            Some(Ok(patch)) if patch.text.is_empty() => {
                frame.render_widget("No changes to show.", body)
            }
            Some(Ok(patch)) => {
                let height = usize::from(body.height);
                self.top = self.top.min(patch.lines.saturating_sub(height));
                super::draw_scrollbar(frame, body, self.top, patch.lines);
                let lines: Vec<_> = patch
                    .text
                    .lines()
                    .skip(self.top)
                    .take(height)
                    .map(if patch.difftastic {
                        ansi_line
                    } else {
                        diff_line
                    })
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

pub(super) fn ansi_line(mut text: &str) -> Line<'_> {
    let mut line = Line::default();
    let mut style = Style::default();
    while let Some((before, rest)) = text.split_once("\x1b[") {
        if !before.is_empty() {
            line.push_span(clean_span(before).style(style));
        }
        let end = rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';');
        let Some(after) = end.strip_prefix('m') else {
            line.push_span("\\u{1b}[");
            text = rest;
            continue;
        };
        let mut codes = rest[..rest.len() - end.len()].split(';');
        while let Some(code) = codes.next() {
            style = match code {
                "" | "0" => Style::default(),
                "1" => style.bold(),
                "2" => style.dim(),
                "3" => style.italic(),
                "4" => style.underlined(),
                "22" => style.not_bold().not_dim(),
                "23" => style.not_italic(),
                "24" => style.not_underlined(),
                "38" | "48" => {
                    let mut number = || codes.next()?.parse::<u8>().ok();
                    let colour = match number() {
                        Some(5) => number().map(Color::Indexed),
                        Some(2) => match (number(), number(), number()) {
                            (Some(r), Some(g), Some(b)) => Some(Color::Rgb(r, g, b)),
                            _ => None,
                        },
                        _ => None,
                    };
                    match colour {
                        Some(c) if code == "38" => style.fg(c),
                        Some(c) => style.bg(c),
                        None => style,
                    }
                }
                "39" => style.fg(Color::Reset),
                "49" => style.bg(Color::Reset),
                _ => match code.parse::<u8>() {
                    Ok(n @ 30..=37) => style.fg(Color::Indexed(n - 30)),
                    Ok(n @ 90..=97) => style.fg(Color::Indexed(n - 90 + 8)),
                    _ => style,
                },
            };
        }
        text = after;
    }
    if !text.is_empty() {
        line.push_span(clean_span(text).style(style));
    }
    line
}

#[test]
fn markdown_colours_do_not_turn_colour_components_into_modifiers() {
    let line = ansi_line("\x1b[38;2;1;2;3mLeaf\x1b[0m\x1b[38;5;228;48;5;63;1mGlow");
    assert_eq!(line.spans[0].style, Style::new().fg(Color::Rgb(1, 2, 3)));
    assert_eq!(
        line.spans[1].style,
        Style::new()
            .fg(Color::Indexed(228))
            .bg(Color::Indexed(63))
            .bold()
    );
}

#[test]
fn difftastic_colours_reset_and_other_controls_stay_visible() {
    let line = ansi_line("\x1b[91;1mold\x1b[0m → \x1b[92mnew\x1b[2J");
    assert_eq!(line.to_string(), "old → new\\u{1b}[2J");
    assert_eq!(
        line.spans[0].style,
        Style::new().fg(Color::Indexed(9)).bold()
    );
    assert_eq!(line.spans[1].style, Style::default());
    assert_eq!(line.spans[2].style.fg, Some(Color::Indexed(10)));
}

fn clean_span(text: &str) -> Span<'_> {
    if text.contains(char::is_control) {
        let mut clean = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '\t' => clean.push_str("    "),
                c if c.is_control() => clean.extend(c.escape_default()),
                c => clean.push(c),
            }
        }
        Span::from(clean)
    } else {
        Span::from(text)
    }
}

fn diff_line(text: &str) -> Line<'_> {
    let line = Line::from(clean_span(text));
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
