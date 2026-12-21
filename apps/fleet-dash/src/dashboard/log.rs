use std::{
    io,
    path::PathBuf,
    thread::{self, JoinHandle},
};

use fleet_core::{Commit, Head, Stash, recent_commits, stashes};
use fleet_watch::MonitoredRepository;
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Stylize,
    text::{Line, Span},
    widgets::Paragraph,
};

#[derive(Default)]
pub(super) struct Log {
    path: PathBuf,
    head: String,
    showing_stashes: bool,
    stashes_dirty: bool,
    log_tab: Rect,
    stash_tab: Rect,
    left: u16,
    worker: Option<JoinHandle<io::Result<Entries>>>,
    entries: Option<io::Result<Entries>>,
}

enum Entries {
    Commits(Vec<Commit>),
    Stashes(Vec<Stash>),
}

impl Log {
    pub(super) fn pan(&mut self, delta: i16) -> bool {
        if self.showing_stashes {
            return false;
        }
        self.left = self.left.saturating_add_signed(delta);
        true
    }

    pub(super) fn switch_tab(&mut self) {
        self.showing_stashes = !self.showing_stashes;
        self.path.clear();
    }

    pub(super) fn click_tab(&mut self, pos: Position) {
        let inactive = if self.showing_stashes {
            self.log_tab
        } else {
            self.stash_tab
        };
        if inactive.contains(pos) {
            self.switch_tab();
        }
    }

    pub(super) fn invalidate_stashes(&mut self) {
        if self.showing_stashes {
            self.stashes_dirty = true;
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.worker.is_some()
    }

    pub(super) fn poll(&mut self) {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            self.finish();
        }
    }

    pub(super) fn finish(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.entries = Some(
                worker
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("Log worker failed"))),
            );
        }
    }

    pub(super) fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        repo: &MonitoredRepository,
        focused: bool,
    ) {
        let tab = |name: &'static str, active| {
            if active { name.green() } else { name.reset() }
        };
        let prefix = Span::raw("─[3]─");
        let log = tab("Log", !self.showing_stashes);
        let separator = " - ".reset();
        let stash = tab("Stash", self.showing_stashes);
        let x = area.x + 1 + prefix.width() as u16;
        self.log_tab = Rect::new(x, area.y, log.width() as u16, 1);
        self.stash_tab = Rect::new(
            self.log_tab.right() + separator.width() as u16,
            area.y,
            stash.width() as u16,
            1,
        );
        let title = Line::from(vec![prefix, log, separator, stash]);
        let block = super::panel(title, focused);
        let block = if area.height < 3 {
            block.borders(super::pane_borders(area))
        } else {
            block.title_bottom(
                Line::from(repo.path.to_string_lossy())
                    .dark_gray()
                    .right_aligned(),
            )
        };
        let body = block.inner(area);
        frame.render_widget(block, area);
        if repo.stale {
            if self.showing_stashes {
                self.path.clear();
            }
            return frame.render_widget("Repository data is stale".red(), body);
        }
        if self.showing_stashes {
            return self.draw_stashes(frame, body, repo);
        }
        let latest = match &repo.summary.latest_commit {
            Ok(None) => return frame.render_widget("No commits yet".dark_gray(), body),
            Err(_) => return frame.render_widget("Commit unavailable".red(), body),
            Ok(Some(commit)) => commit,
        };

        // Keep only one Git query in flight while the selection moves through the fleet.
        if self.worker.is_none() && (self.path != repo.path || self.head != latest.id) {
            self.path.clone_from(&repo.path);
            self.head.clone_from(&latest.id);
            self.left = 0;
            self.entries = None;
            let path = self.path.clone();
            self.worker = Some(thread::spawn(move || {
                recent_commits(path, 100).map(Entries::Commits)
            }));
        }
        let mut lines = vec![commit_line(latest, Some(repo))];
        match &self.entries {
            Some(Ok(Entries::Commits(commits)))
                if commits.first().is_some_and(|c| c.id == latest.id) =>
            {
                lines.extend(
                    commits
                        .iter()
                        .skip(1)
                        .take(usize::from(body.height - 1))
                        .map(|c| commit_line(c, None)),
                );
            }
            Some(Err(error)) => lines.push(Line::from(format!("Log unavailable: {error}")).red()),
            _ => {}
        }
        if self.left > 0 {
            let width = lines.iter().map(Line::width).max().unwrap_or_default();
            let overflow = width.saturating_sub(usize::from(body.width));
            self.left = overflow.min(usize::from(self.left)) as u16;
        }
        frame.render_widget(Paragraph::new(lines).scroll((0, self.left)), body);
    }

    fn draw_stashes(&mut self, frame: &mut Frame, body: Rect, repo: &MonitoredRepository) {
        match repo.summary.stash_count {
            Ok(0) => {
                self.path.clear();
                return frame.render_widget("No stashes".dark_gray(), body);
            }
            Err(_) => {
                self.path.clear();
                return frame.render_widget("Stash unavailable".red(), body);
            }
            Ok(_) => {}
        }
        if self.path != repo.path {
            self.entries = None;
            self.stashes_dirty = true;
        }
        if self.worker.is_none() && self.stashes_dirty {
            self.path.clone_from(&repo.path);
            self.stashes_dirty = false;
            let path = self.path.clone();
            self.worker = Some(thread::spawn(move || stashes(path).map(Entries::Stashes)));
        }
        match &self.entries {
            Some(Ok(Entries::Stashes(items))) if items.is_empty() => {
                frame.render_widget("No stashes".dark_gray(), body);
            }
            Some(Ok(Entries::Stashes(items))) => {
                let lines = items
                    .iter()
                    .take(usize::from(body.height))
                    .map(|item| {
                        Line::from(vec![
                            item.selector.as_str().cyan().bold(),
                            "  ".into(),
                            item.message.as_str().into(),
                        ])
                    })
                    .collect::<Vec<_>>();
                frame.render_widget(Paragraph::new(lines), body);
            }
            Some(Err(error)) => {
                frame.render_widget(format!("Stash unavailable: {error}").red(), body);
            }
            _ => frame.render_widget("Loading stashes…".dark_gray(), body),
        }
    }
}

fn commit_line<'a>(commit: &'a Commit, head: Option<&'a MonitoredRepository>) -> Line<'a> {
    let mut line = Line::from(vec![
        "* ".into(),
        format!("{:.8} ", commit.id).yellow().bold(),
    ]);
    if let Some(repo) = head {
        line.push_span("(".yellow());
        line.push_span("HEAD".light_cyan().bold());
        if let Ok(Head::Branch(branch)) = &repo.summary.head {
            line.push_span(" → ".light_cyan());
            line.push_span(branch.as_str().light_green().bold());
        }
        if let Ok(Some(up)) = &repo.summary.upstream {
            if up.ahead == 0 && up.behind == 0 {
                line.push_span(", ".yellow());
                line.push_span(
                    up.reference
                        .strip_prefix("refs/remotes/")
                        .unwrap_or(&up.reference)
                        .light_red(),
                );
            }
        }
        line.push_span(") ".yellow());
    }
    line.push_span(Span::raw(commit.subject.as_str()));
    line
}
