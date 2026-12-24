use std::{
    collections::HashMap,
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use fleet_watch::MonitorSnapshot;
use ratatui::{style::Color, text::Span};
use serde_json::Value;

use crate::config::{Config, RexScope};

const INTERVAL: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Unknown,
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

impl State {
    fn parse(value: &Value) -> Self {
        match value.as_str() {
            Some("working") => Self::Working,
            Some("blocked") => Self::Blocked,
            Some("error") => Self::Error,
            Some("done") => Self::Done,
            Some("idle") => Self::Idle,
            _ => Self::Unknown,
        }
    }

    fn indicator(self) -> (&'static str, Color) {
        match self {
            Self::Working => ("◐", Color::Cyan),
            Self::Blocked => ("▲", Color::Yellow),
            Self::Error => ("✕", Color::Red),
            Self::Done => ("✓", Color::Green),
            Self::Idle => ("○", Color::DarkGray),
            Self::Unknown => ("◇", Color::DarkGray),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Target {
    session: String,
    block: String,
    process: String,
    pub(super) pid: Option<u64>,
}

impl Target {
    pub(super) fn focus(&self) -> Result<(), String> {
        self.focus_with(rex, |args| {
            let output = command(args)
                .output()
                .map_err(|e| format!("Cannot run Rex: {e}"))?;
            if output.status.success() {
                return Ok(());
            }
            let stderr = String::from_utf8_lossy(&output.stderr);
            let message = stderr
                .lines()
                .find(|s| !s.is_empty())
                .unwrap_or("Command failed");
            Err(format!(
                "Rex: {}",
                message
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>()
            ))
        })
    }

    fn focus_with(
        &self,
        query: impl Fn(&[&str]) -> Option<Value>,
        mut act: impl FnMut(&[&str]) -> Result<(), String>,
    ) -> Result<(), String> {
        let pid = self.pid.ok_or("Rex did not report the agent PID")?;
        let identity = query(&["whoami", "--json"]).ok_or("Cannot contact Rex")?;
        let current = identity["session_id"]
            .as_str()
            .ok_or("Run fleet-dash in a Rex session to jump")?;
        let client = if current != self.session {
            let reply = query(&["client", "ls", "-s", current, "--json"])
                .ok_or("Cannot list Rex clients")?;
            let mut clients = reply["clients"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| c["connection_state"] == "connected" && c["info"]["kind"] == "app");
            let id = clients
                .next()
                .and_then(|c| c["client_id"].as_str())
                .ok_or("No Rex app attached to this session")?;
            if clients.next().is_some() {
                return Err(
                    "Multiple Rex apps attached; select the target session manually".into(),
                );
            }
            Some(id.to_owned())
        } else {
            None
        };
        let process = query(&[
            "block",
            "call",
            "-s",
            &self.session,
            "-b",
            &self.block,
            "process",
        ])
        .ok_or("Agent pane unavailable in Rex")?;
        let fg = &process["foreground"];
        if fg["pid"] != pid || fg["name"] != self.process {
            return Err("Agent is no longer in the foreground of this pane".into());
        }
        if let Some(client) = client {
            act(&[
                "-C",
                &client,
                "do",
                "session.select",
                &format!("session_id={}", self.session),
            ])?;
        }
        act(&["block", "focus", "-s", &self.session, &self.block])
    }
}

#[derive(Debug, Clone)]
pub(super) struct Agent {
    name: &'static str,
    state: State,
    pub(super) target: Arc<Target>,
    kind: Option<&'static str>,
    progress: Option<u8>,
    pub(super) detail: Option<Arc<str>>,
}

impl Agent {
    fn new(name: &'static str, state: State, target: Target) -> Self {
        Self {
            name,
            state,
            target: Arc::new(target),
            kind: None,
            progress: None,
            detail: None,
        }
    }

    pub(super) fn heading(&self) -> Span<'static> {
        let (icon, color) = self.state.indicator();
        let status = match self.state {
            State::Unknown => "Unknown",
            State::Idle => "Idle",
            State::Working => "Working",
            State::Done => "Done",
            State::Blocked => "Blocked",
            State::Error => "Error",
        };
        let mut text = format!("{icon} {}  {status}", self.name);
        if let Some(kind) = self.kind {
            text.push_str(": ");
            text.push_str(kind);
        }
        if let Some(progress) = self.progress {
            text.push_str(&format!(" {progress}%"));
        }
        Span::styled(text, color)
    }
}

#[derive(Debug, Default)]
pub(super) struct Agents(HashMap<PathBuf, Vec<Agent>>);

impl Agents {
    fn collect<'a>(
        sessions: &[(PathBuf, Agent)],
        paths: impl Iterator<Item = &'a Path> + Clone,
    ) -> Self {
        let mut agents = Self::default();
        for (cwd, agent) in sessions {
            let Some(path) = paths
                .clone()
                .filter(|path| cwd.starts_with(path))
                .max_by_key(|path| path.components().count())
            else {
                continue;
            };
            if let Some(group) = agents.0.get_mut(path) {
                group.push(agent.clone());
            } else {
                agents.0.insert(path.to_owned(), vec![agent.clone()]);
            }
        }
        for group in agents.0.values_mut() {
            group.sort_by_key(|agent| (std::cmp::Reverse(agent.state), agent.target.pid));
        }
        agents
    }

    pub(super) fn at(&self, path: &Path) -> &[Agent] {
        self.0.get(path).map_or(&[], Vec::as_slice)
    }

    pub(super) fn contains(&self, path: &Path) -> bool {
        self.0.contains_key(path)
    }

    pub(super) fn attention(&self, path: &Path) -> bool {
        self.at(path)
            .first()
            .is_some_and(|agent| agent.state >= State::Done)
    }

    pub(super) fn label(&self, path: &Path) -> Option<Span<'static>> {
        let (agent, others) = self.at(path).split_first()?;
        let (icon, color) = agent.state.indicator();
        let label = if others.is_empty() {
            format!("{icon} {}", agent.name)
        } else {
            format!("{icon} {} +{}", agent.name, others.len())
        };
        Some(Span::styled(label, color))
    }

    #[cfg(test)]
    pub(super) fn pair(path: &Path, reverse: bool) -> Self {
        let mut agents = Self::fixture(path, true);
        let group = agents.0.get_mut(path).unwrap();
        group.push(Agent::new("OMP", State::Working, Target::fixture(43)));
        if reverse {
            group.reverse();
        }
        agents
    }

    #[cfg(test)]
    pub(super) fn fixture(path: &Path, attention: bool) -> Self {
        let mut agent = Agent::new("OMP", State::Working, Target::fixture(42));
        if attention {
            agent.state = State::Blocked;
            agent.kind = Some("permission");
            agent.detail = Some("Allow cargo test?".into());
        }
        Self(HashMap::from([(path.to_owned(), vec![agent])]))
    }
}

#[cfg(test)]
impl Target {
    fn fixture(pid: u64) -> Self {
        Self {
            session: "session:one".into(),
            block: format!("block:{pid}"),
            process: "omp".into(),
            pid: Some(pid),
        }
    }
}

pub(super) struct Monitor {
    sessions: Arc<Mutex<Vec<(PathBuf, Agent)>>>,
}

impl Monitor {
    pub(super) fn start(config: &Config) -> Option<Self> {
        if !config.rex_integration {
            return None;
        }
        let session = match config.rex_scope {
            RexScope::All => None,
            RexScope::Session => Some(env::var("REX_BLOCK").ok().filter(|id| !id.is_empty())?),
        };
        let sessions = Arc::new(Mutex::new(Vec::new()));
        let publisher = Arc::downgrade(&sessions);
        thread::Builder::new()
            .name("rex".into())
            .spawn(move || {
                while publisher.strong_count() > 0 {
                    let started = Instant::now();
                    let current = poll(session.as_deref(), rex);
                    if let Some(shared) = publisher.upgrade() {
                        *shared.lock().unwrap() = current;
                    } else {
                        break;
                    }
                    thread::sleep(INTERVAL.saturating_sub(started.elapsed()));
                }
            })
            .ok()?;
        Some(Self { sessions })
    }

    pub(super) fn latest(&self, snapshot: &MonitorSnapshot) -> Agents {
        Agents::collect(
            &self.sessions.lock().unwrap(),
            snapshot.repositories.iter().map(|repo| repo.path.as_path()),
        )
    }
}

fn command(args: &[&str]) -> Command {
    let mut cmd = Command::new("rex");
    cmd.args(["--autostart=false", "--timeout=500ms"])
        .args(args);
    cmd
}

fn rex(args: &[&str]) -> Option<Value> {
    let output = command(args).stderr(Stdio::null()).output().ok()?;
    output.status.success().then_some(())?;
    serde_json::from_slice(&output.stdout).ok()
}

fn poll(session: Option<&str>, rex: impl Fn(&[&str]) -> Option<Value>) -> Vec<(PathBuf, Agent)> {
    let mut sessions = Vec::new();
    let Some(identity) = rex(&["whoami", "--json"]) else {
        return sessions;
    };
    let Some(host) = identity["host_id"].as_str().filter(|s| !s.is_empty()) else {
        return sessions;
    };
    // Rex only supports JSON block listings for one session at a time.
    let mut scan = |session: &str| {
        let Some(listing) = rex(&["block", "ls", "-s", session, "--json"]) else {
            return;
        };
        for id in local_shells(&listing, host) {
            let call = |method: &str| rex(&["block", "call", "-s", session, "-b", id, method]);
            let Some(process) = call("process") else {
                continue;
            };
            let fg = &process["foreground"];
            let Some(cwd) = fg["cwd"]
                .as_str()
                .map(Path::new)
                .filter(|p| p.is_absolute())
            else {
                continue;
            };
            let status = call("program_status").unwrap_or_default();
            if let Some(agent) = identify(fg, &status, session, id) {
                sessions.push((cwd.canonicalize().unwrap_or_else(|_| cwd.to_owned()), agent));
            }
        }
    };
    if let Some(id) = session {
        scan(identity["session_id"].as_str().unwrap_or(id));
    } else if let Some(list) = rex(&["ls", "--json"]) {
        for entry in list["sessions"].as_array().into_iter().flatten() {
            if let Some(id) = entry["session_id"].as_str().filter(|id| !id.is_empty()) {
                scan(id);
            }
        }
    }
    sessions
}

fn local_shells<'a>(listing: &'a Value, host: &'a str) -> impl Iterator<Item = &'a str> {
    listing["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |block| {
            block["host_id"] == host && block["flavor"] == "com.superlogical.terminal.shell"
        })
        .filter_map(|block| block["block_id"].as_str().filter(|id| !id.is_empty()))
}

fn app(value: &Value) -> Option<&'static str> {
    match Path::new(value.as_str()?).file_name()?.to_str()? {
        "omp" => Some("OMP"),
        "claude" | "claude-code" => Some("Claude"),
        "codex" => Some("Codex"),
        "gemini" | "gemini-cli" => Some("Gemini"),
        "opencode" => Some("OpenCode"),
        "pi" => Some("Pi"),
        "aider" => Some("Aider"),
        "copilot" => Some("Copilot"),
        "cursor-agent" => Some("Cursor"),
        _ => None,
    }
}

fn detail(record: &Value) -> Option<Arc<str>> {
    let mut text = String::new();
    for key in ["title", "msg"] {
        let Some(value) = record[key]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        else {
            continue;
        };
        if value == text {
            continue;
        }
        if !text.is_empty() {
            text.push_str(" · ");
        }
        text.extend(value.chars().filter(|c| !c.is_control()).take(512));
    }
    (!text.is_empty()).then(|| text.into())
}

fn identify(fg: &Value, status: &Value, session: &str, block: &str) -> Option<Agent> {
    let foreground = app(&fg["name"]);
    let pid = fg["pid"].as_u64().filter(|pid| *pid != 0);
    let target = || Target {
        session: session.into(),
        block: block.into(),
        process: fg["name"].as_str().unwrap_or_default().into(),
        pid,
    };
    if let Some(pid) = pid {
        for record in status["records"].as_array().into_iter().flatten() {
            let owner = &record["owner"];
            if owner["pid"] != pid
                || owner["name"]
                    .as_str()
                    .is_some_and(|name| fg["name"] != name)
            {
                continue;
            }
            if let Some(name) = app(&record["effective_app"])
                .or_else(|| app(&record["app"]))
                .or_else(|| app(&owner["name"]))
                .or(foreground)
            {
                let mut agent = Agent::new(name, State::parse(&record["state"]), target());
                agent.detail = detail(record);
                if agent.state == State::Blocked {
                    agent.kind = match record["kind"].as_str() {
                        Some("permission") => Some("permission"),
                        Some("question") => Some("question"),
                        Some("auth") => Some("authentication"),
                        _ => None,
                    };
                }
                if matches!(agent.state, State::Working | State::Blocked) {
                    agent.progress = record["progress"]
                        .as_u64()
                        .filter(|&p| p <= 100)
                        .map(|p| p as u8);
                }
                return Some(agent);
            }
        }
    }
    Some(Agent::new(foreground?, State::Unknown, target()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn all_sessions_finds_agents_even_if_one_session_disappears() {
        let run = |args: &[&str]| match args {
            ["whoami", "--json"] => Some(json!({"host_id":"local"})),
            ["ls", "--json"] => Some(json!({"sessions":[
                {"session_id":"dashboard"}, {"session_id":"gone"}, {"session_id":"other"}
            ]})),
            ["block", "ls", "-s", "dashboard", "--json"] => Some(json!({"blocks":[]})),
            ["block", "ls", "-s", "other", "--json"] => Some(json!({"blocks":[{
                "block_id":"agent", "host_id":"local", "flavor":"com.superlogical.terminal.shell"
            }]})),
            ["block", "call", "-s", "other", "-b", "agent", "process"] => {
                Some(json!({"foreground":{"pid":42,"name":"omp","cwd":"/"}}))
            }
            [
                "block",
                "call",
                "-s",
                "other",
                "-b",
                "agent",
                "program_status",
            ] => Some(json!({"records":[{"owner":{"pid":42},"app":"omp","state":"working"}]})),
            _ => None,
        };
        assert!(poll(Some("dashboard"), run).is_empty());
        let agents = poll(None, run);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].1.name, "OMP");
        assert_eq!(agents[0].1.state, State::Working);
    }

    #[test]
    fn changed_or_closed_pane_never_receives_focus() {
        for reply in [
            None,
            Some(json!({"foreground":{"name":"omp","pid":99}})),
            Some(json!({"foreground":{"name":"zsh","pid":42}})),
        ] {
            let result = Target::fixture(42).focus_with(
                |args| match args {
                    ["whoami", "--json"] => Some(json!({"session_id":"session:one"})),
                    _ => reply.clone(),
                },
                |_| panic!("must not switch focus"),
            );
            assert!(result.is_err());
        }
    }

    #[test]
    fn cross_session_jump_requires_one_app_and_successful_selection() {
        let target = Target::fixture(42);
        let client =
            json!({"info":{"kind":"app"},"connection_state":"connected","client_id":"viewer"});
        for count in 0..=2 {
            for denied in [false, true] {
                let mut actions = Vec::new();
                let result = target.focus_with(
                    |args| match args {
                        ["whoami", "--json"] => Some(json!({"session_id":"session:other"})),
                        ["client", "ls", "-s", "session:other", "--json"] => {
                            Some(json!({"clients":vec![client.clone();count]}))
                        }
                        [
                            "block",
                            "call",
                            "-s",
                            "session:one",
                            "-b",
                            "block:42",
                            "process",
                        ] => Some(json!({"foreground":{"name":"omp","pid":42}})),
                        _ => None,
                    },
                    |args| {
                        actions.push(args.join(" "));
                        if denied {
                            Err("Remote Control disabled".into())
                        } else {
                            Ok(())
                        }
                    },
                );
                if count != 1 {
                    assert!(result.is_err() && actions.is_empty());
                } else {
                    assert_eq!(
                        actions[0],
                        "-C viewer do session.select session_id=session:one"
                    );
                    if denied {
                        assert_eq!(result.unwrap_err(), "Remote Control disabled");
                        assert_eq!(actions.len(), 1);
                    } else {
                        result.unwrap();
                        assert_eq!(actions[1], "block focus -s session:one block:42");
                    }
                }
            }
        }
    }

    #[test]
    fn only_local_terminal_blocks_are_queried() {
        let listing = json!({"blocks": [
            {"host_id":"here", "block_id":"local", "flavor":"com.superlogical.terminal.shell"},
            {"host_id":"away", "block_id":"remote", "flavor":"com.superlogical.terminal.shell"},
            {"host_id":"here", "block_id":"other", "flavor":"browser"},
            {"block_id":"missing", "flavor":"com.superlogical.terminal.shell"}
        ]});
        assert!(local_shells(&listing, "here").eq(["local"]));
    }

    #[test]
    fn only_foreground_agent_records_supply_state() {
        let status = json!({"records":[
            {"owner":{"pid":1},"app":"codex","state":"error"},
            {"owner":{"pid":2},"effective_app":"omp","state":"working"}
        ]});
        let agent = identify(&json!({"name":"node","pid":2}), &status, "session", "pane").unwrap();
        assert_eq!(agent.name, "OMP");
        assert_eq!(agent.state, State::Working);
        for name in ["zsh", "fleet-dash", "node"] {
            assert!(identify(&json!({"name":name,"pid":3}), &status, "session", "pane").is_none());
        }
        let fg = json!({"name":"/bin/codex","pid":3});
        assert_eq!(
            identify(&fg, &status, "session", "pane").unwrap().state,
            State::Unknown
        );
        assert_eq!(
            identify(&fg, &Value::Null, "session", "pane")
                .unwrap()
                .state,
            State::Unknown
        );
    }

    #[test]
    fn agent_details_only_come_from_the_active_process() {
        let status = json!({"records":[
            {"owner":{"pid":7,"name":"old"},"state":"error","msg":"previous process"},
            {"owner":{"pid":7,"name":"omp"},"state":"blocked","kind":"question",
             "progress":60,"title":"Build","msg":"Run tests?\n\u{1b}"}
        ]});
        let agent = identify(&json!({"pid":7,"name":"omp"}), &status, "session", "pane").unwrap();
        assert_eq!(agent.heading().content, "▲ OMP  Blocked: question 60%");
        assert_eq!(agent.detail.as_deref(), Some("Build · Run tests?"));
        assert_eq!(agent.target.pid, Some(7));
    }

    #[test]
    fn nested_checkout_owns_its_sessions_and_surfaces_attention_first() {
        let parent = Path::new("/repo");
        let child = Path::new("/repo/.trees/topic");
        let sessions = [
            (
                child.join("src"),
                Agent::new("OMP", State::Working, Target::fixture(1)),
            ),
            (
                child.to_owned(),
                Agent::new("Codex", State::Blocked, Target::fixture(2)),
            ),
            (
                PathBuf::from("/repo-other"),
                Agent::new("OMP", State::Error, Target::fixture(3)),
            ),
        ];
        let agents = Agents::collect(&sessions, [child, parent].into_iter());
        assert!(!agents.contains(parent));
        assert!(agents.attention(child));
        assert_eq!(agents.at(child)[1].heading().content, "◐ OMP  Working");
        let label = agents.label(child).unwrap();
        assert_eq!(label.content, "▲ Codex +1");
        assert_eq!(label.style.fg, Some(Color::Yellow));
    }
}
