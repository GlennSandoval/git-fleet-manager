mod links;

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Log,
    Stash,
    Readme,
    Worktrees,
    Agents,
}

const TABS: [(Tab, &str); 5] = [
    (Tab::Log, "Log"),
    (Tab::Stash, "Stash"),
    (Tab::Readme, "README"),
    (Tab::Worktrees, "Worktrees"),
    (Tab::Agents, "Agents"),
];

#[derive(Default)]
pub(super) struct Log {
    path: PathBuf,
    head: String,
    tab: Tab,
    has_stashes: bool,
    has_readme: bool,
    has_worktrees: bool,
    agent_rows: Vec<Arc<crate::rex::Target>>,
    agent_row: usize,
    agent_area: Rect,
    dirty: bool,
    tabs: [Rect; TABS.len()],
    visible_links: Vec<(Rect, std::sync::Arc<str>)>,
    renderers: [Option<Renderer>; RENDERERS.len()],
    readme_width: u16,
    top: usize,
    left: u16,
    worker: Option<JoinHandle<io::Result<Entries>>>,
    entries: Option<io::Result<Entries>>,
}

enum Entries {
    Commits(Vec<Commit>),
    Stashes(Vec<Stash>),
    Readme {
        text: String,
        lines: usize,
        rendered: bool,
        links: Vec<links::Link>,
    },
}

#[derive(Clone, Copy)]
enum Renderer {
    Leaf,
    Glow,
    Bat,
}

const RENDERERS: [Renderer; 3] = [Renderer::Leaf, Renderer::Glow, Renderer::Bat];

impl Renderer {
    fn command(self) -> &'static str {
        match self {
            Self::Leaf => "leaf",
            Self::Glow => "glow",
            Self::Bat => "bat",
        }
    }

    fn available(&self) -> bool {
        Command::new(self.command())
            .arg("--version")
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && output.stdout.split(u8::is_ascii_whitespace).next()
                        == Some(self.command().as_bytes())
            })
    }

    fn render(self, file: &Path, width: u16) -> Option<(String, Vec<links::Link>)> {
        let colour = std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
        let mut command = Command::new(self.command());
        match self {
            Self::Leaf => {
                let mode = if colour { "ansi" } else { "plain" };
                command.arg("--inline").arg(format!("{mode}:{width}"));
            }
            Self::Glow => {
                command
                    .args([
                        "--images=false",
                        "-s",
                        if colour { "dark" } else { "ascii" },
                    ])
                    .arg("-w")
                    .arg(width.to_string())
                    .arg("-");
            }
            Self::Bat => {
                command
                    .args([
                        "--paging=never",
                        "--style=plain",
                        "--language=md",
                        "--wrap=character",
                        if colour {
                            "--color=always"
                        } else {
                            "--color=never"
                        },
                    ])
                    .arg(format!("--terminal-width={width}"));
            }
        }
        let (output, targets) = if matches!(self, Self::Leaf) {
            links::render_leaf(command, &fs::read_to_string(file).ok()?)?
        } else {
            (
                command.stdin(fs::File::open(file).ok()?).output().ok()?,
                Vec::new(),
            )
        };
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8(output.stdout).ok()?;
        if text.trim().is_empty() {
            return None;
        }
        match self {
            Self::Bat => Some((text, Vec::new())),
            Self::Leaf => links::extract(text, Some(&targets)),
            Self::Glow => links::extract(text, None),
        }
    }
}

fn readme(
    root: PathBuf,
    width: u16,
    renderers: [Option<Renderer>; RENDERERS.len()],
) -> io::Result<Entries> {
    let file = root.join("README.md");
    if !fs::symlink_metadata(&file)?.is_file() {
        return Err(io::Error::other("Not a regular file"));
    }
    let rendered = renderers
        .into_iter()
        .flatten()
        .find_map(|renderer| renderer.render(&file, width));
    let (text, links, rendered) = match rendered {
        Some((text, links)) => (text, links, true),
        None => (fs::read_to_string(file)?, Vec::new(), false),
    };
    Ok(Entries::Readme {
        lines: text.lines().count(),
        links,
        text,
        rendered,
    })
}

impl Log {
    pub(super) fn new() -> Self {
        Self {
            renderers: RENDERERS.map(|r| r.available().then_some(r)),
            ..Self::default()
        }
    }

    pub(super) fn pan(&mut self, delta: i16) -> bool {
        if self.tab == Tab::Stash {
            return false;
        }
        self.left = self.left.saturating_add_signed(delta);
        true
    }

    pub(super) fn scroll(&mut self, delta: isize) -> bool {
        if !matches!(self.tab, Tab::Readme | Tab::Worktrees | Tab::Agents) {
            return false;
        }
        if self.tab == Tab::Agents {
            let last = self.agent_rows.len().saturating_sub(1);
            let mut next = self.agent_row.saturating_add_signed(delta).min(last);
            if delta.abs() == 1 && self.agent_area.height > 1 {
                if delta > 0 && self.agent_rows.get(next) == self.selected_agent() {
                    next = (next + 1).min(last);
                }
                if next > 0 && self.agent_rows.get(next) == self.agent_rows.get(next - 1) {
                    next -= 1;
                }
            }
            self.agent_row = next;
            return true;
        }
        self.top = self.top.saturating_add_signed(delta);
        true
    }

    fn enabled(&self, tab: Tab) -> bool {
        match tab {
            Tab::Log => true,
            Tab::Stash => self.has_stashes,
            Tab::Readme => self.has_readme,
            Tab::Worktrees => self.has_worktrees,
            Tab::Agents => !self.agent_rows.is_empty(),
        }
    }

    fn select(&mut self, tab: Tab) {
        if self.tab != tab && self.enabled(tab) {
            self.tab = tab;
            self.path.clear();
        }
    }

    pub(super) fn show_agents(&mut self) {
        self.select(Tab::Agents);
        self.agent_row = 0;
    }

    pub(super) fn selected_agent(&self) -> Option<&Arc<crate::rex::Target>> {
        if self.tab != Tab::Agents {
            return None;
        }
        self.agent_rows.get(self.agent_row)
    }

    pub(super) fn switch_tab(&mut self, forward: bool) {
        let index = TABS.iter().position(|&(tab, _)| tab == self.tab).unwrap();
        let step = if forward { 1 } else { TABS.len() - 1 };
        for offset in 1..TABS.len() {
            let tab = TABS[(index + step * offset) % TABS.len()].0;
            if self.enabled(tab) {
                self.select(tab);
                break;
            }
        }
    }

    pub(super) fn click(&mut self, pos: Position) -> Option<std::sync::Arc<str>> {
        if let Some(index) = self.tabs.iter().position(|area| area.contains(pos)) {
            self.select(TABS[index].0);
            return None;
        }
        if self.tab == Tab::Agents && self.agent_area.contains(pos) {
            let index = self.top + usize::from(pos.y - self.agent_area.y);
            if index < self.agent_rows.len() {
                self.agent_row = index;
            }
            return None;
        }
        self.visible_links
            .iter()
            .find(|(r, _)| r.contains(pos))
            .map(|(_, url)| url.clone())
    }

    pub(super) fn update_agents(
        &mut self,
        repo: &MonitoredRepository,
        repositories: &[MonitoredRepository],
        agents: &crate::rex::Agents,
    ) {
        let previous = self.selected_agent().cloned();
        self.agent_rows.clear();
        self.agent_rows.extend(
            agent_rows(repo, repositories, agents).map(|(_, agent, _)| Arc::clone(&agent.target)),
        );
        if self.path != repo.path || previous.is_none() {
            self.agent_row = 0;
        } else if self.selected_agent() != previous.as_ref() {
            self.agent_row = self
                .agent_rows
                .iter()
                .position(|t| Some(t) == previous.as_ref())
                .unwrap_or(0);
        }
        if self.tab == Tab::Agents && self.agent_rows.is_empty() {
            self.select(Tab::Log);
        }
    }

    pub(super) fn invalidate(&mut self, repo: &MonitoredRepository) {
        self.dirty = true;
        self.has_stashes = !matches!(repo.summary.stash_count, Ok(0));
        self.has_readme = repo.path.join("README.md").is_file();
        self.has_worktrees = repo.worktrees.is_some();
        if !self.enabled(self.tab) {
            self.select(Tab::Log);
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
        repositories: &[MonitoredRepository],
        agents: &crate::rex::Agents,
        focused: bool,
        collapsed: bool,
    ) {
        self.visible_links.clear();
        let show_agents = self.enabled(Tab::Agents) || area.width >= 51;
        let narrow = area.width < if show_agents { 51 } else { 42 };
        self.tabs.fill(Rect::default());
        let mut title = Line::from(Span::raw(if collapsed {
            "─[3]─Log"
        } else if narrow {
            "[3]"
        } else {
            "─[3]─"
        }));
        for (i, (tab, name)) in TABS.into_iter().enumerate() {
            if collapsed {
                break;
            }
            let name = match tab {
                Tab::Agents if !show_agents => break,
                Tab::Stash if area.width < 41 && show_agents => "St",
                Tab::Readme if area.width < 41 && show_agents => "MD",
                _ => name,
            };
            if i != 0 {
                title.push_span(if narrow { " " } else { " - " }.reset());
            }
            let x = area.x + 1 + title.width() as u16;
            self.tabs[i] = Rect::new(x, area.y, name.len() as u16, 1);
            title.push_span(if !self.enabled(tab) {
                name.dark_gray()
            } else if self.tab == tab {
                name.green()
            } else {
                name.reset()
            });
        }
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
            self.dirty = true;
            return frame.render_widget("Repository data is stale".red(), body);
        }
        if !collapsed && self.tab == Tab::Agents {
            return self.draw_agents(frame, body, repo, repositories, agents);
        }
        if !collapsed && self.tab == Tab::Worktrees {
            return self.draw_worktrees(frame, body, repo, repositories, agents);
        }
        if !collapsed && self.tab == Tab::Readme {
            let width = body.width;
            if self.renderers.iter().any(Option::is_some) && self.readme_width != width {
                self.readme_width = width;
                self.dirty = true;
            }
            let renderers = self.renderers;
            self.load(repo, move |path| readme(path, width, renderers));
            return self.draw_readme(frame, body);
        }
        if !collapsed && self.tab == Tab::Stash {
            return self.draw_stashes(frame, body, repo);
        }
        let latest = match &repo.summary.latest_commit {
            Ok(None) => return frame.render_widget("No commits yet".dark_gray(), body),
            Err(_) => return frame.render_widget("Commit unavailable".red(), body),
            Ok(Some(commit)) => commit,
        };

        if collapsed {
            return frame.render_widget(commit_line(latest, Some(repo)), body);
        }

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
        Self::draw_lines(frame, body, lines, &mut self.left);
    }

    fn draw_lines(frame: &mut Frame, body: Rect, lines: Vec<Line<'_>>, left: &mut u16) {
        if *left > 0 {
            let width = lines.iter().map(Line::width).max().unwrap_or_default();
            let overflow = width.saturating_sub(usize::from(body.width));
            *left = overflow.min(usize::from(*left)) as u16;
        }
        frame.render_widget(Paragraph::new(lines).scroll((0, *left)), body);
    }

    fn load(
        &mut self,
        repo: &MonitoredRepository,
        read: impl FnOnce(PathBuf) -> io::Result<Entries> + Send + 'static,
    ) {
        if self.path != repo.path {
            self.entries = None;
            self.dirty = true;
            self.top = 0;
            self.left = 0;
        }
        if self.worker.is_none() && self.dirty {
            self.path.clone_from(&repo.path);
            self.dirty = false;
            let path = self.path.clone();
            self.worker = Some(thread::spawn(move || read(path)));
        }
    }

    fn draw_readme(&mut self, frame: &mut Frame, body: Rect) {
        match &self.entries {
            Some(Ok(Entries::Readme {
                text,
                lines,
                rendered,
                links,
            })) => {
                let height = usize::from(body.height);
                self.top = self.top.min(lines.saturating_sub(height));
                let rows = text
                    .lines()
                    .skip(self.top)
                    .take(height)
                    .map(|line| {
                        if *rendered {
                            super::diff::ansi_line(line)
                        } else {
                            Line::from(line)
                        }
                    })
                    .collect::<Vec<_>>();
                Self::draw_lines(frame, body, rows, &mut self.left);
                let first = links.partition_point(|link| link.row < self.top);
                for link in &links[first..] {
                    if link.row >= self.top + height {
                        break;
                    }
                    if let Some(rect) = link.visible(body, self.top, self.left) {
                        frame
                            .buffer_mut()
                            .set_style(rect, ratatui::style::Style::new().underlined());
                        self.visible_links.push((rect, link.url.clone()));
                    }
                }
            }
            Some(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
                frame.render_widget("No README.md".dark_gray(), body);
            }
            Some(Err(error)) => {
                frame.render_widget(format!("README unavailable: {error}").red(), body);
            }
            _ => frame.render_widget("Loading README…".dark_gray(), body),
        }
    }

    fn draw_agents(
        &mut self,
        frame: &mut Frame,
        body: Rect,
        repo: &MonitoredRepository,
        repositories: &[MonitoredRepository],
        agents: &crate::rex::Agents,
    ) {
        if self.path != repo.path {
            self.path.clone_from(&repo.path);
            self.top = 0;
            self.left = 0;
        }
        let rows = agent_rows(repo, repositories, agents);
        self.agent_area = body;
        let total = self.agent_rows.len();
        let height = usize::from(body.height);
        let detail = height > 1 && self.agent_rows.get(self.agent_row + 1) == self.selected_agent();
        self.top = self
            .top
            .min(self.agent_row)
            .min(total.saturating_sub(height))
            .max((self.agent_row + 1 + usize::from(detail)).saturating_sub(height));
        let lines = rows
            .skip(self.top)
            .take(height)
            .map(|(checkout, agent, detail)| {
                if let Some(text) = detail {
                    return Line::from(text);
                }
                let mut line = Line::from(agent.heading().bold());
                line.push_span("  ");
                line.push_span(Span::raw(super::branch(checkout)).cyan());
                if let Some(pid) = agent.target.pid {
                    line.push_span(format!("  PID {pid}").dark_gray());
                }
                if checkout.path != repo.path {
                    line.push_span("  ");
                    line.push_span(checkout.path.to_string_lossy());
                }
                line
            })
            .collect();
        let y = body.y + (self.agent_row - self.top) as u16;
        frame.render_widget("›".light_green().bold(), Rect::new(body.x, y, 1, 1));
        let content = Rect::new(body.x + 2, body.y, body.width - 2, body.height);
        Self::draw_lines(frame, content, lines, &mut self.left);
        super::draw_scrollbar(frame, body, self.top, total);
    }

    fn draw_worktrees(
        &mut self,
        frame: &mut Frame,
        body: Rect,
        repo: &MonitoredRepository,
        repositories: &[MonitoredRepository],
        agents: &crate::rex::Agents,
    ) {
        let Some(group) = &repo.worktrees else { return };
        let trees = match &group.entries {
            Ok(trees) => trees,
            Err(error) => {
                return frame.render_widget(format!("Worktrees unavailable: {error}").red(), body);
            }
        };
        let height = usize::from(body.height);
        if self.path != repo.path {
            self.path.clone_from(&repo.path);
            self.left = 0;
            self.top = trees
                .iter()
                .position(|tree| tree.path == repo.path)
                .unwrap_or(0)
                .saturating_sub(height / 2);
        }
        self.top = self.top.min(trees.len().saturating_sub(height));
        let lines = trees
            .iter()
            .skip(self.top)
            .take(height)
            .map(|tree| {
                let current = tree.path == repo.path;
                let mut line = Line::from(if current {
                    "* ".green().bold()
                } else {
                    "  ".into()
                });
                if tree.bare {
                    line.push_span("bare".dark_gray());
                } else if let Some(branch) = &tree.branch {
                    line.push_span(branch.strip_prefix("refs/heads/").unwrap_or(branch).cyan());
                } else if tree.detached {
                    let head = tree.head.as_deref().unwrap_or_default();
                    line.push_span(format!("detached {head:.8}").yellow());
                } else {
                    line.push_span("unknown HEAD".red());
                }
                if !tree.bare {
                    let watched = repositories.iter().any(|other| {
                        other.path == tree.path
                            && other
                                .worktrees
                                .as_ref()
                                .is_some_and(|g| std::sync::Arc::ptr_eq(group, g))
                    });
                    if !watched {
                        line.push_span(" [not watched]".dark_gray());
                    } else if let Some(agent) = agents.label(&tree.path) {
                        line.push_span("  ");
                        line.push_span(agent);
                    }
                }
                line.push_span("  ");
                line.push_span(tree.path.to_string_lossy());
                line
            })
            .collect();
        Self::draw_lines(frame, body, lines, &mut self.left);
        super::draw_scrollbar(frame, body, self.top, trees.len());
    }

    fn draw_stashes(&mut self, frame: &mut Frame, body: Rect, repo: &MonitoredRepository) {
        if repo.summary.stash_count.is_err() {
            self.path.clear();
            return frame.render_widget("Stash unavailable".red(), body);
        }
        self.load(repo, |path| stashes(path).map(Entries::Stashes));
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

fn agent_rows<'a>(
    repo: &'a MonitoredRepository,
    repositories: &'a [MonitoredRepository],
    agents: &'a crate::rex::Agents,
) -> impl Iterator<
    Item = (
        &'a MonitoredRepository,
        &'a crate::rex::Agent,
        Option<&'a str>,
    ),
> {
    let checkouts = std::iter::once(repo).chain(repo.worktrees.iter().flat_map(move |group| {
        repositories.iter().filter(move |other| {
            other.path != repo.path
                && other
                    .worktrees
                    .as_ref()
                    .is_some_and(|g| std::sync::Arc::ptr_eq(group, g))
        })
    }));
    checkouts.flat_map(move |checkout| {
        agents.at(&checkout.path).iter().flat_map(move |agent| {
            std::iter::once((checkout, agent, None)).chain(
                agent
                    .detail
                    .as_deref()
                    .map(|text| (checkout, agent, Some(text))),
            )
        })
    })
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
