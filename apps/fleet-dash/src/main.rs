mod config;
mod dashboard;
mod fetch;
mod resume;
mod rex;

use std::{
    env, io,
    num::NonZeroUsize,
    panic,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    },
    execute,
    terminal::{EnterAlternateScreen, enable_raw_mode},
};
use fleet_core::{DiscoveryOptions, RootConfig};
use fleet_watch::Monitor;

use dashboard::Dashboard;

const USAGE: &str = "Usage: fleet-dash [--depth N] [DIRECTORY ...]

Watch local Git repositories under one or more non-overlapping directories.
Defaults to the current directory and a search depth of 2 (root = 0).
Also watches registered worktrees inside these roots, including nested checkouts.
Fetches remotes once per shared repository on discovery and every 15 minutes by default.
Set auto_fetch = false or change fetch_interval_minutes in ~/.config/fleet-dash/config.toml.

Press / to search repository names, paths and branches. Enter applies, Esc cancels.
Press f then d dirty, a ahead, b behind, v diverged, r recent (24h), u unseen, g agents, or c clear.
Press A for the next visible checkout with a blocked, failed or finished Rex agent.
Press G in Repositories to jump to a Rex agent. In Agents, select with j/k and press Enter or G.
Press n/N for the next/previous visible checkout with unseen local changes (blue dot).
Search and quick filters combine. Esc in Repositories clears both.
Press l to cycle through wide, compact and split layouts when space allows.
Press Tab to cycle panes, or 1 for Repositories, 2 for Files or 3 for tabs or Diff.
Click an available tab. Use [ and ] to switch tabs or select a file in other panes.
Worktrees lists registered paths and branches. * marks the selected checkout.
Agents shows Rex sessions for this checkout and its monitored worktrees.
In Log, README, Worktrees and Agents, use Left/Right to pan across long lines.
Use Up/Down or k/j to move. Press Enter or click a file to open its diff.
The wheel moves through repositories, files or diff lines under the pointer.
In a diff, use j/k or PgUp/PgDn to scroll, Left/Right to pan and Esc to close.
Press r to refresh or q to quit.";

fn lazygit_available() -> bool {
    Command::new("lazygit")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn main() -> io::Result<()> {
    let token = env::var_os("OSC7577_TOKEN");
    if token.is_some() {
        // SAFETY: still single-threaded. Git helpers and other children must not
        // inherit the ability to register a command for this terminal.
        unsafe { env::remove_var("OSC7577_TOKEN") };
    }
    let mut args = env::args_os().skip(1);
    let mut paths = Vec::new();
    let mut depth = 2;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{USAGE}");
                if lazygit_available() {
                    println!("Press g to open LazyGit for the selected repository.");
                }
                return Ok(());
            }
            Some("--depth") => {
                depth = args
                    .next()
                    .and_then(|value| value.to_str()?.parse::<usize>().ok())
                    .ok_or_else(|| io::Error::other("--depth needs a non-negative integer"))?;
            }
            Some("--") => {
                paths.extend(args.map(PathBuf::from));
                break;
            }
            Some(flag) if flag.starts_with('-') => {
                return Err(io::Error::other(format!("Unknown option: {flag}\n{USAGE}")));
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    if paths.is_empty() {
        paths.push(env::current_dir()?);
    }
    let multiple = paths.len() > 1;
    let roots = paths
        .into_iter()
        .enumerate()
        .map(|(i, path)| RootConfig {
            id: (i + 1).to_string(),
            path,
            options: DiscoveryOptions {
                max_depth: depth,
                ..Default::default()
            },
        })
        .collect();
    let config = config::load()?;
    let workers = thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
    eprintln!("fleet-dash: scanning repositories...");
    let monitor = Monitor::start_with_worktrees(roots, workers, Duration::from_secs(30))?;
    let rex = rex::Monitor::start(&config);
    let resume = token
        .filter(|_| config.rex_integration)
        .and_then(resume::Resume::new);
    let result = run(
        &monitor,
        rex,
        multiple,
        Dashboard::new(config),
        resume.as_ref(),
    );
    if result.is_ok() {
        if let Some(resume) = resume {
            resume.clear();
        }
    }
    result
        .and(execute!(io::stdout(), DisableMouseCapture))
        .and(ratatui::try_restore())
}

fn run(
    monitor: &Monitor,
    rex: Option<rex::Monitor>,
    multiple: bool,
    mut app: Dashboard,
    resume: Option<&resume::Resume>,
) -> io::Result<()> {
    app.lazygit = lazygit_available();
    let mut terminal = ratatui::try_init()?;
    let restore = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = execute!(io::stdout(), DisableMouseCapture);
        restore(info);
    }));
    execute!(io::stdout(), EnableMouseCapture)?;
    if let Some(resume) = resume {
        resume.report();
    }
    let mut next = Instant::now();
    loop {
        if Instant::now() >= next {
            let snapshot = monitor.snapshot();
            if let Some(rex) = &rex {
                app.agents = rex.latest(&snapshot);
            }
            app.update(snapshot);
            next = Instant::now() + Duration::from_secs(1);
        }
        terminal.draw(|frame| app.draw(frame, multiple))?;
        while let Some(remaining) = next.checked_duration_since(Instant::now()) {
            let timeout = if app.loading() {
                remaining.min(Duration::from_millis(40))
            } else {
                remaining
            };
            if !event::poll(timeout)? {
                break;
            }
            let key = match event::read()? {
                Event::Mouse(mouse) => {
                    if app.mouse(mouse) {
                        break;
                    }
                    continue;
                }
                Event::Resize(..) => break,
                Event::Key(key) if key.kind != KeyEventKind::Release => key,
                _ => continue,
            };
            match key.code {
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Ok(());
                }
                code if app.filtering() => {
                    app.key(code);
                }
                KeyCode::Char('q') => return Ok(()),
                KeyCode::Char('r') => monitor.refresh(),
                KeyCode::Char('g') if key.modifiers.is_empty() => {
                    let Some(path) = app.lazygit_path() else {
                        continue;
                    };
                    execute!(io::stdout(), DisableMouseCapture)?;
                    terminal.show_cursor()?;
                    ratatui::try_restore()?;
                    let result = Command::new("lazygit").current_dir(path).status();
                    enable_raw_mode()?;
                    execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
                    if let Some(resume) = resume {
                        resume.report();
                    }
                    terminal.clear()?;
                    app.action_error = match result {
                        Ok(status) if status.success() => None,
                        Ok(status) => Some(format!("LazyGit exited: {status}")),
                        Err(err) => Some(format!("Cannot start LazyGit: {err}")),
                    };
                    monitor.refresh();
                    next = Instant::now();
                }
                code if app.key(code) => {
                    if let Some(target) = app.pending_focus.take() {
                        app.action_error = target.focus().err();
                    }
                }
                KeyCode::Esc => return Ok(()),
                _ => continue,
            }
            break;
        }
    }
}
