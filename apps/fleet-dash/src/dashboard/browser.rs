use std::{env, process::Command};

use crate::config::OpenLinks;

pub(super) fn allowed(policy: OpenLinks) -> bool {
    match policy {
        OpenLinks::Always => return true,
        OpenLinks::Never => return false,
        OpenLinks::Auto => {}
    }
    if ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|key| env::var_os(key).is_some())
    {
        return false;
    }
    let Some(block) = env::var_os("REX_BLOCK") else {
        return true;
    };
    // Clients can attach after startup. Only trust a confirmed local session at click time.
    !block.is_empty()
        && Command::new("rex")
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
            .is_ok_and(|out| out.status.success() && local_clients(&out.stdout))
}

fn local_clients(output: &[u8]) -> bool {
    let Ok(reply) = serde_json::from_slice::<serde_json::Value>(output) else {
        return false;
    };
    let Some(clients) = reply["clients"].as_array() else {
        return false;
    };
    let mut found = false;
    for client in clients {
        match client["connection_state"].as_str() {
            Some("lost") => continue,
            Some("connected")
                if client["info"]["kind"] == "app"
                    && client["principal"]["transport"] == "unix"
                    && client["principal"]["kind"] == "peer" =>
            {
                found = true
            }
            _ => return false,
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn require_at_least_one_local_app_and_no_remote_or_unknown_clients() {
        let local = json!({"connection_state":"connected", "info":{"kind":"app"}, "principal":{"transport":"unix","kind":"peer"}});
        let remote = json!({"connection_state":"connected", "info":{"kind":"app"}, "principal":{"transport":"tcp"}});
        let lost = json!({"connection_state":"lost"});
        let check =
            |clients| local_clients(&serde_json::to_vec(&json!({"clients":clients})).unwrap());
        assert!(check(json!([local, lost])));
        assert!(!check(json!([local, remote])));
        assert!(!check(json!([remote])));
        assert!(!check(json!([local, {}])));
        assert!(!check(json!([lost])));
        assert!(!check(json!([])));
        assert!(!local_clients(b"invalid"));
    }
}
