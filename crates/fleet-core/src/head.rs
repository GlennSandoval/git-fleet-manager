use std::io;
use std::path::Path;
use std::process::Command;

/// The current branch, or the commit checked out in detached HEAD state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    /// A branch name, including a branch with no commits yet.
    Branch(String),
    /// The full object ID of the checked-out commit.
    Detached(String),
}

/// Read the current HEAD without changing the repository.
///
/// Git must be on PATH. Invalid repositories, Git failures, and non-UTF-8
/// branch names are returned as errors.
pub fn head(path: impl AsRef<Path>) -> io::Result<Head> {
    let path = path.as_ref();
    let output = Command::new("git").arg("-C").arg(path)
        .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
        .env("GIT_TERMINAL_PROMPT", "0").output()?;
    if output.status.success() {
        return parse_line(output.stdout).map(Head::Branch);
    }
    if output.status.code() != Some(1) {
        return Err(git_error("symbolic-ref", &output));
    }
    let output = Command::new("git").arg("-C").arg(path)
        .args(["rev-parse", "--verify", "HEAD^{commit}"])
        .env("GIT_TERMINAL_PROMPT", "0").output()?;
    if !output.status.success() { return Err(git_error("rev-parse", &output)); }
    parse_line(output.stdout).map(Head::Detached)
}

fn parse_line(mut bytes: Vec<u8>) -> io::Result<String> {
    if bytes.pop() != Some(b'\n') || bytes.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid Git HEAD output"));
    }
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn git_error(command: &str, output: &std::process::Output) -> io::Error {
    io::Error::other(format!("git {command} failed ({}): {}", output.status, String::from_utf8_lossy(&output.stderr).trim()))
}
