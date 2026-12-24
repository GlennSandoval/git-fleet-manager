use std::{collections::HashMap, time::SystemTime};

use fleet_core::RepositoryId;
use ratatui::widgets::Clear;

use super::*;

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
    Unseen,
    Agents,
}

const OPTIONS: [(char, &str, Option<Quick>); 8] = [
    ('d', "Dirty", Some(Quick::Dirty)),
    ('a', "Ahead", Some(Quick::Ahead)),
    ('b', "Behind", Some(Quick::Behind)),
    ('v', "Diverged", Some(Quick::Diverged)),
    ('r', "Recent (24h)", Some(Quick::Recent)),
    ('u', "Unseen changes", Some(Quick::Unseen)),
    ('g', "Agents", Some(Quick::Agents)),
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
    seen: HashMap<RepositoryId, Instant>,
}

impl Filter {
    pub(super) fn active(&self) -> bool {
        !self.query.is_empty() || self.quick.is_some()
    }

    pub(super) fn unseen(&self, repo: &MonitoredRepository) -> bool {
        !repo.stale
            && repo.last_change.is_some()
            && self.seen.get(&repo.id).copied() != repo.last_change
    }

    pub(super) fn unseen_only(&self) -> bool {
        self.quick == Some(Quick::Unseen)
    }

    fn matches(
        &self,
        repo: &MonitoredRepository,
        agents: &crate::rex::Agents,
        time: i64,
        instant: Instant,
        keep: Option<&RepositoryId>,
    ) -> bool {
        let Some(quick) = self.quick else { return true };
        match quick {
            Quick::Agents => agents.contains(&repo.path),
            _ if repo.stale => false,
            Quick::Dirty => matches!(state(repo), State::Dirty),
            Quick::Unseen => self.unseen(repo) || keep == Some(&repo.id),
            Quick::Recent => {
                let recent = time - DAY as i64..=time;
                activity_age(repo, instant).is_some()
                    || matches!(&repo.summary.latest_commit, Ok(Some(commit)) if recent.contains(&commit.author_time))
            }
            Quick::Ahead => matches!(&repo.summary.upstream, Ok(Some(up)) if up.ahead > 0),
            Quick::Behind => matches!(&repo.summary.upstream, Ok(Some(up)) if up.behind > 0),
            Quick::Diverged => {
                matches!(&repo.summary.upstream, Ok(Some(up)) if up.ahead > 0 && up.behind > 0)
            }
        }
    }

    pub(super) fn collect(
        &self,
        repos: &[MonitoredRepository],
        agents: &crate::rex::Agents,
        visible: &mut Vec<usize>,
        keep: Option<&RepositoryId>,
    ) {
        visible.clear();
        if !self.active() {
            visible.extend(0..repos.len());
            return;
        }
        // Keep the checkout being read until the user leaves it, even after
        // its dot clears. Live search previews aren't visits.
        let keep = match &self.input {
            Input::Search { selection, .. } => selection.as_ref(),
            _ => keep,
        };
        let time = now();
        let instant = Instant::now();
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
            (self.matches(repo, agents, time, instant, keep)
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
        let needed = OPTIONS.len() as u16 + 2;
        let height = needed.min(area.height);
        let popup = Rect::new(
            (area.width - 30) / 2,
            (area.height - height) / 2,
            30,
            height,
        );
        let mut block = panel("─Quick filter · Esc cancel", true);
        if height == OPTIONS.len() as u16 {
            block = Block::new().borders(Borders::LEFT | Borders::RIGHT);
        } else if height < needed {
            block = block.borders(Borders::TOP | Borders::LEFT | Borders::RIGHT);
        }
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
        frame.render_widget(Paragraph::new(rows).block(block), popup);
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
        } else if can_clear && self.quick == Some(Quick::Agents) {
            ["A attention  f filter  Esc clear", "A attention  Esc clear"]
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

    pub(super) fn mark_seen(&mut self) {
        if matches!(self.filter.input, Input::Search { .. }) {
            return;
        }
        let Some(&index) = self.visible.get(self.selected) else {
            return;
        };
        let repo = &self.snapshot.repositories[index];
        if let Some(change) = repo.last_change.filter(|_| !repo.stale) {
            if let Some(seen) = self.filter.seen.get_mut(&repo.id) {
                *seen = change;
            } else {
                self.filter.seen.insert(repo.id.clone(), change);
            }
        }
    }

    pub(super) fn filter_key(&mut self, key: KeyCode) {
        let previous = self.visible.get(self.selected).copied();
        let mut preferred = previous;
        let mut keep = None;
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
                    keep = previous;
                    self.filter.input = Input::Normal;
                }
                KeyCode::Esc => {
                    self.filter.query = std::mem::take(original);
                    preferred = self
                        .snapshot
                        .repositories
                        .iter()
                        .position(|repo| Some(&repo.id) == selection.as_ref());
                    keep = preferred;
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
        self.filter.collect(
            &self.snapshot.repositories,
            &self.agents,
            &mut self.visible,
            keep.map(|i| &self.snapshot.repositories[i].id),
        );
        self.selected = preferred
            .and_then(|i| self.visible.binary_search(&i).ok())
            .unwrap_or(0);
        self.clicked_row = None;
        if previous != self.visible.get(self.selected).copied() {
            self.reset_details();
        }
        self.mark_seen();
    }
}
