use std::{env, process::Command};

use crate::config::OpenLinks;

#[derive(Debug, PartialEq)]
enum Target {
    Host,
    Client(String),
    Preview,
}

pub(super) fn open_link(policy: OpenLinks, url: &str) -> bool {
    match target(policy) {
        Target::Host => open::that_detached(url).is_ok(),
        Target::Preview => false,
        Target::Client(id) => Command::new("rex")
            .args([
                "--autostart=false",
                "--timeout",
                "1s",
                "-C",
                &id,
                "do",
                "client.url.open",
            ])
            .arg(format!("url={url}"))
            .output()
            .is_ok_and(|out| out.status.success()),
    }
}

fn target(policy: OpenLinks) -> Target {
    match policy {
        OpenLinks::Always => return Target::Host,
        OpenLinks::Never => return Target::Preview,
        OpenLinks::Auto => {}
    }
    if ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|key| env::var_os(key).is_some())
    {
        return Target::Preview;
    }
    let Some(block) = env::var_os("REX_BLOCK") else {
        return Target::Host;
    };
    if block.is_empty() {
        return Target::Preview;
    }
    // Clients can attach after startup. Resolve the destination at click time.
    Command::new("rex")
        .args([
            "--autostart=false",
            "--timeout",
            "500ms",
            "client",
            "ls",
            "-s",
        ])
        .arg(block)
        .arg("--json")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| serde_json::from_slice(&out.stdout).ok())
        .map_or(Target::Preview, |reply| rex_target(&reply))
}

fn rex_target(reply: &serde_json::Value) -> Target {
    let Some(clients) = reply["clients"].as_array() else {
        return Target::Preview;
    };
    let mut target = Target::Preview;
    for client in clients {
        match client["connection_state"].as_str() {
            Some("lost") => continue,
            Some("connected") if client["info"]["kind"] == "app" => {}
            _ => return Target::Preview,
        }
        let principal = &client["principal"];
        match (principal["transport"].as_str(), principal["kind"].as_str()) {
            (Some("unix"), Some("peer")) | (Some("named_pipe"), Some("windows_peer"))
                if !matches!(target, Target::Client(_)) =>
            {
                target = Target::Host
            }
            (Some("tcp" | "tailscale"), _) if target == Target::Preview => {
                let Some(id) = client["client_id"].as_str().filter(|id| !id.is_empty()) else {
                    return Target::Preview;
                };
                target = Target::Client(id.to_owned());
            }
            _ => return Target::Preview,
        }
    }
    target
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_only_unambiguous_sessions() {
        let local = json!({"connection_state":"connected", "info":{"kind":"app"}, "principal":{"transport":"unix","kind":"peer"}});
        let lost = json!({"connection_state":"lost"});
        let check = |clients| rex_target(&json!({"clients":clients}));
        assert_eq!(check(json!([local, lost])), Target::Host);
        assert_eq!(check(json!([local, local])), Target::Host);
        assert_eq!(check(json!([local, {}])), Target::Preview);
        assert_eq!(check(json!([lost])), Target::Preview);
        assert_eq!(check(json!([])), Target::Preview);
        for transport in ["tcp", "tailscale"] {
            let mut remote = json!({"connection_state":"connected","info":{"kind":"app"},"principal":{"transport":transport}});
            assert_eq!(check(json!([remote])), Target::Preview);
            remote["client_id"] = json!("device");
            assert_eq!(
                check(json!([remote, lost])),
                Target::Client("device".into())
            );
            assert_eq!(check(json!([remote, local])), Target::Preview);
            assert_eq!(check(json!([local, remote])), Target::Preview);
            assert_eq!(check(json!([remote, remote])), Target::Preview);
        }
    }
}
