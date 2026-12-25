use std::{
    env,
    ffi::{OsStr, OsString},
    io::{self, IsTerminal, Write},
    process,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

pub(super) struct Resume {
    token: String,
    command: String,
}

impl Resume {
    pub(super) fn new(token: OsString) -> Option<Self> {
        let token = token.into_string().ok()?;
        if !io::stdout().is_terminal()
            || !(22..=64).contains(&token.len())
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return None;
        }
        let exe = env::current_exe().ok()?;
        let cwd = env::current_dir().ok()?;
        let command = command(exe.as_os_str(), cwd.as_os_str(), env::args_os().skip(1))?;
        Some(Self { token, command })
    }

    pub(super) fn report(&self) {
        self.send(&self.command);
    }

    pub(super) fn clear(&self) {
        self.send("clear=1");
    }

    fn send(&self, fields: &str) {
        let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return;
        };
        let message = report(process::id(), now.as_secs(), fields, &self.token);
        let mut out = io::stdout().lock();
        let _ = out.write_all(message.as_bytes()).and_then(|_| out.flush());
    }
}

fn command(exe: &OsStr, cwd: &OsStr, args: impl Iterator<Item = OsString>) -> Option<String> {
    fn encode(value: &OsStr, out: &mut String) -> Option<()> {
        let text = value.to_str()?;
        if text.chars().any(char::is_control) {
            return None;
        }
        STANDARD.encode_string(text, out);
        Some(())
    }

    let mut fields = String::from("argv=");
    encode(exe, &mut fields)?;
    for arg in args {
        fields.push(',');
        encode(&arg, &mut fields)?;
    }
    fields.push_str(":cwd=");
    encode(cwd, &mut fields)?;
    Some(fields)
}

fn report(pid: u32, time: u64, fields: &str, token: &str) -> String {
    let body = format!("pid={pid}:time={time}:{fields}");
    let mac = Sha256::new()
        .chain_update(&body)
        .chain_update(b":")
        .chain_update(token)
        .finalize();
    format!("\x1b]7577;{body}:mac={mac:x}\x1b\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_argument_boundaries_and_working_directory() {
        let args = ["--depth", "0", "--", "repo π", "-other"]
            .into_iter()
            .map(OsString::from);
        assert_eq!(
            command(
                OsStr::new("/bin/fleet-dash"),
                OsStr::new("/tmp/my dir"),
                args
            )
            .unwrap(),
            "argv=L2Jpbi9mbGVldC1kYXNo,LS1kZXB0aA==,MA==,LS0=,cmVwbyDPgA==,LW90aGVy:cwd=L3RtcC9teSBkaXI="
        );
    }

    #[test]
    fn skips_unrepresentable_paths_instead_of_changing_the_watch_roots() {
        use std::os::unix::ffi::OsStringExt;
        for path in [OsString::from("a\nb"), OsString::from_vec(vec![0xff])] {
            assert!(
                command(
                    OsStr::new("/bin/fleet-dash"),
                    OsStr::new("/"),
                    [path].into_iter()
                )
                .is_none()
            );
        }
    }

    #[test]
    fn authenticates_clear_without_sending_the_token() {
        assert_eq!(
            report(74877, 1795543200, "clear=1", "dummy-token-replace-me"),
            "\x1b]7577;pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93\x1b\\"
        );
    }
}
