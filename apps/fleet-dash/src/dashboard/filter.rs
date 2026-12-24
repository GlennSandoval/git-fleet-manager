use std::{collections::HashMap, time::SystemTime};

use fleet_core::RepositoryId;
use ratatui::widgets::Clear;

use super::*;

const DAY: i64 = 24 * 60 * 60;

fn now() -> i64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quick {
    Dirty,
    Ahead,
    Behind,
    Diverged,
    Recent,
}

const OPTIONS: [(char, &str, Option<Quick>); 6] = [
    ('d', "Dirty", Some(Quick::Dirty)),
    ('a', "Ahead", Some(Quick::Ahead)),
    ('b', "Behind", Some(Quick::Behind)),
    ('v', "Diverged", Some(Quick::Diverged)),
    ('r', "Recent (24h)", Some(Quick::Recent)),
    ('c', "Clear quick filter", None),
];

#[derive(Default)]
enum Input {
    #[default]
    Normal,
    Search {
        original: String,
        selection: Option<RepositoryId>,
    },
    Menu,
}

#[derive(Default)]
pub(super) struct Filter {
    query: String,
    quick: Option<Quick>,
    input: Input,
    changed: HashMap<RepositoryId, i64>,
}

impl Filter {
    pub(super) fn active(&self) -> bool {
        !self.query.is_empty() || self.quick.is_some()
    }

    pub(super) fn observe(
        &mut self,
        previous: &[MonitoredRepository],
        repos: &[MonitoredRepository],
    ) {
        let time = now();
        self.changed.retain(|_, at| *at >= time - DAY);
        for (i, repo) in repos.iter().enumerate() {
            if repo.stale {
                continue;
            }
            // The monitor orders rows by root and relative path. Discovery can shift indices.
            let old = previous.get(i).filter(|old| old.id == repo.id).or_else(|| {
                let index = previous
                    .binary_search_by(|old| {
                        old.id
                            .root_id
                            .cmp(&repo.id.root_id)
                            .then_with(|| old.id.relative_path.cmp(&repo.id.relative_path))
                    })
                    .ok()?;
                previous.get(index)
            });
            let Some(old) = old else { continue };
            let (a, b) = (&old.summary, &repo.summary);
            if !old.stale
                && !Arc::ptr_eq(a, b)
                && (a.head.as_ref().ok() != b.head.as_ref().ok()
                    || a.latest_commit.as_ref().ok() != b.latest_commit.as_ref().ok()
                    || a.status.as_ref().ok() != b.status.as_ref().ok())
            {
                self.changed.insert(repo.id.clone(), time);
            }
        }
    }

    fn matches(&self, repo: &MonitoredRepository, time: i64) -> bool {
        let Some(quick) = self.quick else { return true };
        if repo.stale {
            return false;
        }
        match quick {
            Quick::Dirty => matches!(state(repo), State::Dirty),
            Quick::Recent => {
                let recent = time - DAY..=time;
                self.changed
                    .get(&repo.id)
                    .is_some_and(|at| recent.contains(at))
                    || matches!(&repo.summary.latest_commit, Ok(Some(commit)) if recent.contains(&commit.author_time))
            }
            Quick::Ahead => matches!(&repo.summary.upstream, Ok(Some(up)) if up.ahead > 0),
            Quick::Behind => matches!(&repo.summary.upstream, Ok(Some(up)) if up.behind > 0),
            Quick::Diverged => {
                matches!(&repo.summary.upstream, Ok(Some(up)) if up.ahead > 0 && up.behind > 0)
            }
        }
    }

    pub(super) fn collect(&self, repos: &[MonitoredRepository], visible: &mut Vec<usize>) {
        visible.clear();
        if !self.active() {
            visible.extend(0..repos.len());
            return;
        }
        let time = now();
        let query = self.query.to_lowercase();
        let contains = |text: &str| {
            if query.is_ascii() && text.is_ascii() {
                text.as_bytes()
                    .windows(query.len())
                    .any(|s| s.eq_ignore_ascii_case(query.as_bytes()))
            } else {
                text.to_lowercase().contains(&query)
            }
        };
        visible.extend(repos.iter().enumerate().filter_map(|(i, repo)| {
            (self.matches(repo, time)
                && (query.is_empty()
                    || contains(&repo.path.to_string_lossy())
                    || matches!(&repo.summary.head, Ok(Head::Branch(name)) if contains(name))))
            .then_some(i)
        }));
    }

    pub(super) fn draw_menu(&self, frame: &mut Frame) {
        if !matches!(self.input, Input::Menu) {
            return;
        }
        let area = frame.area();
        let popup = Rect::new((area.width - 30) / 2, (area.height - 8) / 2, 30, 8);
        let rows = OPTIONS
            .into_iter()
            .map(|(key, label, quick)| {
                let row = Line::from(format!("  {key}  {label}"));
                if self.quick == quick {
                    row.green().bold()
                } else {
                    row
                }
            })
            .collect::<Vec<_>>();
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(rows).block(panel("─Quick filter · Esc cancel", true)),
            popup,
        );
    }

    pub(super) fn draw_footer(&self, frame: &mut Frame, area: Rect, can_clear: bool) -> bool {
        let editing = matches!(self.input, Input::Search { .. });
        if !editing && !self.active() {
            return false;
        }
        let mut line = Line::default();
        if let Some((_, name, _)) = OPTIONS
            .iter()
            .find(|(_, _, q)| q.is_some() && *q == self.quick)
        {
            line.push_span(format!(" {name} ").yellow().bold());
        }
        if editing || !self.query.is_empty() {
            line.push_span(" /".cyan());
            line.push_span(self.query.as_str());
        }
        if editing {
            line.push_span("▏".green());
        }
        let hints = if editing {
            ["Enter apply  Esc cancel", "Esc cancel"]
        } else if can_clear {
            ["/ edit  f filter  Esc clear", "Esc clear"]
        } else {
            ["/ search  f filter", "f filter"]
        };
        let width = usize::from(area.width);
        let used = line.width();
        if let Some(hint) = hints
            .into_iter()
            .find(|hint| used + hint.len() + 2 <= width)
        {
            frame.render_widget(Line::from(hint).light_blue().right_aligned(), area);
        } else if used > width {
            line = line.right_aligned();
        }
        frame.render_widget(line, area);
        true
    }
}

impl Dashboard {
    pub(crate) fn filtering(&self) -> bool {
        !matches!(self.filter.input, Input::Normal)
    }

    pub(super) fn filter_key(&mut self, key: KeyCode) {
        let previous = self.visible.get(self.selected).copied();
        let mut preferred = previous;
        match &mut self.filter.input {
            Input::Normal => match key {
                KeyCode::Char('/') => {
                    self.set_collapsed(ListPane::Repositories, false);
                    self.filter.input = Input::Search {
                        original: self.filter.query.clone(),
                        selection: self.selected_repo().map(|repo| repo.id.clone()),
                    };
                    return;
                }
                KeyCode::Char('f') => {
                    self.filter.input = Input::Menu;
                    return;
                }
                KeyCode::Esc => {
                    self.filter.query.clear();
                    self.filter.quick = None;
                }
                _ => return,
            },
            Input::Search {
                original,
                selection,
            } => match key {
                KeyCode::Char(c) => self.filter.query.push(c),
                KeyCode::Backspace => {
                    self.filter.query.pop();
                }
                KeyCode::Enter => {
                    self.filter.input = Input::Normal;
                    return;
                }
                KeyCode::Esc => {
                    self.filter.query = std::mem::take(original);
                    preferred = self
                        .snapshot
                        .repositories
                        .iter()
                        .position(|repo| Some(&repo.id) == selection.as_ref());
                    self.filter.input = Input::Normal;
                }
                _ => return,
            },
            Input::Menu => {
                if key == KeyCode::Esc {
                    self.filter.input = Input::Normal;
                    return;
                }
                let Some((_, _, quick)) = OPTIONS
                    .into_iter()
                    .find(|(c, _, _)| key == KeyCode::Char(*c))
                else {
                    return;
                };
                self.filter.quick = if quick == self.filter.quick {
                    None
                } else {
                    quick
                };
                self.filter.input = Input::Normal;
                self.set_collapsed(ListPane::Repositories, false);
            }
        }
        self.filter
            .collect(&self.snapshot.repositories, &mut self.visible);
        self.selected = preferred
            .and_then(|i| self.visible.binary_search(&i).ok())
            .unwrap_or(0);
        self.clicked_row = None;
        if previous != self.visible.get(self.selected).copied() {
            self.reset_details();
        }
    }
}
