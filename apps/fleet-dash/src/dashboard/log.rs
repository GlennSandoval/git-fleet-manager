use std::{
    io,
    path::PathBuf,
    thread::{self, JoinHandle},
};

use fleet_core::{Commit, Head, recent_commits};
use fleet_watch::MonitoredRepository;
use ratatui::{
    Frame,
    layout::Rect,
    style::Stylize,
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

#[derive(Default)]
pub(super) struct Log {
    path: PathBuf,
    head: String,
    worker: Option<JoinHandle<io::Result<Vec<Commit>>>>,
    commits: Option<io::Result<Vec<Commit>>>,
}

impl Log {
    pub(super) fn pending(&self) -> bool {
        self.worker.is_some()
    }

    pub(super) fn poll(&mut self) {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            let worker = self.worker.take().unwrap();
            self.commits = Some(
                worker
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("Log worker failed"))),
            );
        }
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, area: Rect, repo: &MonitoredRepository) {
        let block = super::panel(" Log ", false).title_bottom(
            Line::from(repo.path.to_string_lossy())
                .dark_gray()
                .right_aligned(),
        );
        let body = block.inner(area);
        frame.render_widget(block, area);
        let latest = match &repo.summary.latest_commit {
            _ if repo.stale => return frame.render_widget("Repository data is stale".red(), body),
            Ok(None) => return frame.render_widget("No commits yet".dark_gray(), body),
            Err(_) => return frame.render_widget("Commit unavailable".red(), body),
            Ok(Some(commit)) => commit,
        };

        // Keep only one Git query in flight while the selection moves through the fleet.
        if self.worker.is_none() && (self.path != repo.path || self.head != latest.id) {
            self.path.clone_from(&repo.path);
            self.head.clone_from(&latest.id);
            self.commits = None;
            let path = self.path.clone();
            self.worker = Some(thread::spawn(move || recent_commits(path, 100)));
        }
        let mut lines = vec![commit_line(latest, Some(repo))];
        match &self.commits {
            Some(Ok(commits)) if commits.first().is_some_and(|c| c.id == latest.id) => {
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
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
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
