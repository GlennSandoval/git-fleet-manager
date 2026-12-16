mod dashboard;

use std::{
    env, io,
    num::NonZeroUsize,
    panic,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    },
    execute,
};
use fleet_core::{DiscoveryOptions, RootConfig};
use fleet_watch::Monitor;

use dashboard::Dashboard;

const USAGE: &str = "Usage: fleet-dash [--depth N] [DIRECTORY ...]

Watch local Git repositories under one or more non-overlapping directories.
Defaults to the current directory and a search depth of 2 (root = 0).

Click a repository to select it. Scroll over the list to change repositories
or over the details to scroll changed paths.
Up/Down or k/j select a repository, [ and ] scroll files, r refreshes, q quits.";

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let mut paths = Vec::new();
    let mut depth = 2;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{USAGE}");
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
    let workers = thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
    eprintln!("fleet-dash: scanning repositories...");
    let monitor = Monitor::start(roots, workers, Duration::from_secs(30))?;
    let result = run(&monitor, multiple);
    result
        .and(execute!(io::stdout(), DisableMouseCapture))
        .and(ratatui::try_restore())
}

fn run(monitor: &Monitor, multiple: bool) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let restore = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = execute!(io::stdout(), DisableMouseCapture);
        restore(info);
    }));
    execute!(io::stdout(), EnableMouseCapture)?;
    let mut app = Dashboard::default();
    let mut next = Instant::now();
    loop {
        if Instant::now() >= next {
            app.update(monitor.snapshot());
            next = Instant::now() + Duration::from_secs(1);
        }
        terminal.draw(|frame| app.draw(frame, multiple))?;
        while let Some(remaining) = next.checked_duration_since(Instant::now()) {
            if !event::poll(remaining)? {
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
                KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Ok(());
                }
                KeyCode::Char('r') => monitor.refresh(),
                KeyCode::Up | KeyCode::Char('k') => app.move_by(-1),
                KeyCode::Down | KeyCode::Char('j') => app.move_by(1),
                KeyCode::Char('[') => app.scroll_files(-1),
                KeyCode::Char(']') => app.scroll_files(1),
                _ => continue,
            }
            break;
        }
    }
}
