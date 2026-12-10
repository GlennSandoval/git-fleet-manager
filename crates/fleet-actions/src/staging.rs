//! File and selected-change operations on the Git index.
//!
//! Paths are nonempty, repository-root-relative native paths, not Git
//! pathspecs. Selection indices refer to a particular [`Preview`]. A preview
//! is compared with a fresh diff immediately before applying it. This detects
//! changes observed by that comparison, but is not a transaction: another
//! process can change the index, working tree, HEAD, or Git configuration after
//! the comparison. Callers must coordinate other writers when that matters.
//! Git's index lock only protects the actual index update.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Component, Path};
use std::process::{Command, Stdio};

use crate::{working_tree, ActionError};
use fleet_core::DiffKind;

/// A staging failure. Git's diagnostics are included in `Git` failures.
#[derive(Debug)]
pub enum Error {
    /// No mutation was attempted because confirmation was not supplied.
    ConfirmationRequired,
    /// The path, selection, or diff is not supported.
    Invalid(String),
    /// The selected diff no longer matches the repository.
    Stale,
    /// Git or its execution failed.
    Git(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ConfirmationRequired => write!(f, "confirmation required"),
            Self::Invalid(message) => write!(f, "{message}"),
            Self::Stale => write!(f, "diff changed since preview"),
            Self::Git(message) => write!(f, "{message}"),
        }
    }
}
impl std::error::Error for Error {}

/// A changed line in a preview, without its diff prefix or trailing newline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeLine {
    /// Whether this line is an addition in the displayed forward diff.
    pub addition: bool,
    /// File contents are bytes and are not necessarily UTF-8.
    pub content: Vec<u8>,
    /// Whether the underlying file line has a terminating newline.
    pub has_newline: bool,
}

/// A hunk in the same order as in [`Preview::patch`].
#[derive(Debug, Clone)]
pub struct Hunk {
    /// Changed lines, in patch order; context lines are not selectable.
    pub lines: Vec<ChangeLine>,
}

/// An immutable snapshot of a single file's diff and selectable changes.
#[derive(Debug, Clone)]
pub struct Preview {
    patch: Vec<u8>,
    hunks: Vec<Hunk>,
    parsed: Parsed,
    kind: DiffKind,
    root: std::path::PathBuf,
    path: std::path::PathBuf,
}

impl Preview {
    /// Original Git patch bytes, suitable for display alongside `hunks()`.
    pub fn patch(&self) -> &[u8] { &self.patch }
    /// Hunks and selectable lines in patch order.
    pub fn hunks(&self) -> &[Hunk] { &self.hunks }
}

/// A zero-based hunk or changed-line selection in a specific preview.
#[derive(Debug, Clone, Copy)]
pub enum Selection {
    /// Select every changed line in the hunk.
    Hunk(usize),
    /// Select one changed line; context lines do not have indices.
    Line { hunk: usize, line: usize },
}

/// Stage one file, including an untracked file or a tracked deletion.
///
/// Git errors, including ignored files and index conflicts, are returned. An
/// already staged file can be restaged. This operation does not snapshot the
/// file, and concurrent writers can change its contents during the operation.
pub fn stage_file(repo: impl AsRef<Path>, path: impl AsRef<Path>, confirmed: bool) -> Result<(), Error> {
    file_action(repo.as_ref(), path.as_ref(), confirmed, false)
}

/// Unstage one file, including on an unborn branch. The working tree is not
/// changed. Other processes can alter HEAD or the index during this operation.
pub fn unstage_file(repo: impl AsRef<Path>, path: impl AsRef<Path>, confirmed: bool) -> Result<(), Error> {
    file_action(repo.as_ref(), path.as_ref(), confirmed, true)
}

fn file_action(repo: &Path, path: &Path, confirmed: bool, unstage: bool) -> Result<(), Error> {
    if !confirmed { return Err(Error::ConfirmationRequired); }
    validate_path(path)?;
    let root = root(repo)?;
    if std::fs::symlink_metadata(root.join(path)).is_ok_and(|m| m.file_type().is_dir()) {
        return Err(Error::Invalid("expected a file, not a directory".into()));
    }
    let mut literal = OsString::from(":(top,literal)");
    literal.push(path);
    // Exclude descendants even when a deleted directory no longer exists.
    let mut descendants = OsString::from(":(top,exclude,literal)");
    descendants.push(path);
    descendants.push("/");
    let mut cmd = git(&root);
    if unstage { cmd.args(["reset", "--quiet"]); } else { cmd.arg("add"); }
    cmd.arg("--").arg(literal).arg(descendants);
    run(cmd, None).map(|_| ())
}

/// Read a selectable snapshot of one tracked file's forward Git diff.
///
/// `Unstaged` compares the index to the working tree; `Staged` compares HEAD
/// (or the empty tree on an unborn branch) to the index. Untracked files must
/// first be staged as whole files. The patch uses the same options as
/// `fleet_core::diff_path`, except that path prefixes are fixed to `a/` and
/// `b/` and Git repository/index environment overrides are ignored. Binary,
/// combined, rename, copy and mode changes cannot be selected; use whole-file
/// operations instead. No confirmation is needed for this read-only operation.
pub fn preview(repo: impl AsRef<Path>, path: impl AsRef<Path>, kind: DiffKind) -> Result<Preview, Error> {
    let path = path.as_ref();
    validate_path(path)?;
    let root = root(repo.as_ref())?;
    let patch = diff(&root, path, kind)?;
    if patch.is_empty() { return Err(Error::Invalid("file has no selectable changes".into())); }
    let names = diff_names(&root, path, kind)?;
    #[cfg(not(windows))]
    let expected = path.as_os_str().to_os_string();
    #[cfg(windows)]
    let expected = OsString::from(path.to_str().ok_or_else(|| Error::Invalid("path cannot be represented as Git output".into()))?.replace('\\', "/"));
    let expected = os_bytes(&expected)?;
    if names != [expected.as_slice(), &[0]].concat() {
        return Err(Error::Invalid("diff must contain exactly the requested file".into()));
    }
    let parsed = parse(&patch)?;
    let hunks = parsed.hunks.iter().map(|h| Hunk { lines: h.lines.iter().filter_map(|l| {
        if l.prefix != b'+' && l.prefix != b'-' { return None; }
        Some(ChangeLine { addition: l.prefix == b'+', content: l.content.clone(), has_newline: !l.no_newline })
    }).collect() }).collect();
    Ok(Preview { patch, hunks, parsed, kind, root, path: path.to_owned() })
}

/// Apply selected changes to the index without modifying the working tree.
///
/// For an unstaged preview, selected changes are staged. For a staged preview,
/// selected changes are unstaged. Indices are zero-based; an empty, duplicate,
/// or out-of-range selection is rejected. A stale diff is rejected before Git
/// is invoked, subject to the concurrency limitation in the module docs. Git
/// applies the resulting patch atomically to the index, or returns an error.
pub fn apply(preview: &Preview, selection: &[Selection], confirmed: bool) -> Result<(), Error> {
    if !confirmed { return Err(Error::ConfirmationRequired); }
    let selected = select(&preview.hunks, selection)?;
    if diff(&preview.root, &preview.path, preview.kind)? != preview.patch {
        return Err(Error::Stale);
    }
    let patch = make_patch(&preview.parsed, &selected, preview.kind)?;
    let mut cmd = git(&preview.root);
    cmd.args(["apply", "--cached", "--unidiff-zero", "--whitespace=nowarn"]);
    if preview.kind == DiffKind::Staged { cmd.arg("--reverse"); }
    cmd.arg("-");
    run(cmd, Some(&patch)).map(|_| ())
}

fn select(hunks: &[Hunk], selection: &[Selection]) -> Result<Vec<Vec<bool>>, Error> {
    if selection.is_empty() { return Err(Error::Invalid("selection is empty".into())); }
    let mut selected: Vec<Vec<bool>> = hunks.iter().map(|h| vec![false; h.lines.len()]).collect();
    for item in selection {
        match *item {
            Selection::Hunk(h) => {
                let lines = selected.get_mut(h).ok_or_else(|| Error::Invalid("hunk out of range".into()))?;
                if lines.iter().any(|v| *v) { return Err(Error::Invalid("duplicate selection".into())); }
                lines.fill(true);
            }
            Selection::Line { hunk, line } => {
                let value = selected.get_mut(hunk).and_then(|h| h.get_mut(line)).ok_or_else(|| Error::Invalid("line out of range".into()))?;
                if *value { return Err(Error::Invalid("duplicate selection".into())); }
                *value = true;
            }
        }
    }
    Ok(selected)
}

#[derive(Debug, Clone)]
struct Parsed { header: Vec<Vec<u8>>, hunks: Vec<ParsedHunk>, new_file: bool, deleted_file: bool }
#[derive(Debug, Clone)]
struct ParsedHunk { old_start: i64, old_count: i64, new_start: i64, new_count: i64, lines: Vec<PatchLine> }
#[derive(Debug, Clone)]
struct PatchLine { prefix: u8, content: Vec<u8>, no_newline: bool }

fn parse(patch: &[u8]) -> Result<Parsed, Error> {
    let invalid = || Error::Invalid("unsupported or malformed Git diff".into());
    let mut header = Vec::new();
    let mut hunks: Vec<ParsedHunk> = Vec::new();
    let mut new_file = false;
    let mut deleted_file = false;
    for raw in patch.split_inclusive(|b| *b == b'\n') {
        if !raw.ends_with(b"\n") { return Err(invalid()); }
        let line = &raw[..raw.len() - 1];
        if line.starts_with(b"@@ ") {
            let text = std::str::from_utf8(line).map_err(|_| invalid())?;
            let mut parts = text.split_whitespace();
            if parts.next() != Some("@@") { return Err(invalid()); }
            let (old_start, old_count) = range(parts.next().ok_or_else(invalid)?, '-')?;
            let (new_start, new_count) = range(parts.next().ok_or_else(invalid)?, '+')?;
            if parts.next() != Some("@@") { return Err(invalid()); }
            hunks.push(ParsedHunk { old_start, old_count, new_start, new_count, lines: Vec::new() });
        } else if let Some(hunk) = hunks.last_mut() {
            match line.first() {
                Some(b' ' | b'+' | b'-') => hunk.lines.push(PatchLine { prefix: line[0], content: line[1..].to_vec(), no_newline: false }),
                Some(b'\\') if line == b"\\ No newline at end of file" => {
                    let prev = hunk.lines.last_mut().ok_or_else(invalid)?;
                    if prev.no_newline { return Err(invalid()); }
                    prev.no_newline = true;
                }
                _ => return Err(invalid()),
            }
        } else {
            if line.starts_with(b"diff --git ") && !header.is_empty() { return Err(invalid()); }
            if line.starts_with(b"old mode ") || line.starts_with(b"new mode ") || line.starts_with(b"rename ") || line.starts_with(b"copy ") || line.starts_with(b"Binary files ") || line.starts_with(b"GIT binary patch") || line.starts_with(b"diff --cc ") || line.starts_with(b"diff --combined ") { return Err(invalid()); }
            new_file |= line.starts_with(b"new file mode ");
            deleted_file |= line.starts_with(b"deleted file mode ");
            header.push(raw.to_vec());
        }
    }
    if hunks.is_empty() || header.first().is_none_or(|line| !line.starts_with(b"diff --git ")) { return Err(invalid()); }
    Ok(Parsed { header, hunks, new_file, deleted_file })
}

fn range(value: &str, prefix: char) -> Result<(i64, i64), Error> {
    let invalid = || Error::Invalid("invalid diff hunk range".into());
    let value = value.strip_prefix(prefix).ok_or_else(invalid)?;
    let (start, count) = value.split_once(',').unwrap_or((value, "1"));
    let start = start.parse::<i64>().map_err(|_| invalid())?;
    let count = count.parse::<i64>().map_err(|_| invalid())?;
    if start < 0 || count < 0 || (count > 0 && start == 0) { return Err(invalid()); }
    Ok((start, count))
}

fn make_patch(parsed: &Parsed, selected: &[Vec<bool>], kind: DiffKind) -> Result<Vec<u8>, Error> {
    let all = selected.iter().all(|h| h.iter().all(|s| *s));
    let ordinary = !all && ((parsed.deleted_file && kind == DiffKind::Unstaged) || (parsed.new_file && kind == DiffKind::Staged));
    let mut out = Vec::new();
    for line in &parsed.header {
        if ordinary && (line.starts_with(b"new file mode ") || line.starts_with(b"deleted file mode ") || line.starts_with(b"index ")) { continue; }
        if ordinary && line == b"--- /dev/null\n" {
            let other = parsed.header.iter().find(|l| l.starts_with(b"+++ ")).ok_or_else(|| Error::Invalid("missing file header".into()))?;
            out.extend_from_slice(&opposite_header(other, b"+++ ", b"--- ", b'b', b'a')?);
        } else if ordinary && line == b"+++ /dev/null\n" {
            let other = parsed.header.iter().find(|l| l.starts_with(b"--- ")).ok_or_else(|| Error::Invalid("missing file header".into()))?;
            out.extend_from_slice(&opposite_header(other, b"--- ", b"+++ ", b'a', b'b')?);
        } else { out.extend_from_slice(line); }
    }
    let mut delta = 0i64;
    for (hunk, choices) in parsed.hunks.iter().zip(selected) {
        if !choices.iter().any(|s| *s) { continue; }
        let mut lines: Vec<(u8, &PatchLine)> = Vec::new();
        let mut choice = 0;
        let mut pos = 0;
        while pos < hunk.lines.len() {
            if hunk.lines[pos].prefix == b' ' {
                lines.push((b' ', &hunk.lines[pos]));
                pos += 1;
                continue;
            }
            let mut removed = Vec::new();
            let mut added = Vec::new();
            while pos < hunk.lines.len() && hunk.lines[pos].prefix != b' ' {
                let line = &hunk.lines[pos];
                let chosen = choices[choice];
                choice += 1;
                let is_source = if kind == DiffKind::Unstaged { line.prefix == b'-' } else { line.prefix == b'+' };
                let entry = if chosen { Some((line.prefix, line)) } else if is_source { Some((b' ', line)) } else { None };
                if line.prefix == b'-' { removed.push(entry); } else { added.push(entry); }
                pos += 1;
            }
            // Pair replacements by position so that retained source lines stay
            // beside their corresponding additions rather than moving past them.
            for i in 0..removed.len().max(added.len()) {
                if let Some(Some(entry)) = removed.get(i) { lines.push(*entry); }
                if let Some(Some(entry)) = added.get(i) { lines.push(*entry); }
            }
        }
        let old_count = lines.iter().filter(|(p, _)| *p != b'+').count() as i64;
        let new_count = lines.iter().filter(|(p, _)| *p != b'-').count() as i64;
        let (old_cursor, new_cursor) = if kind == DiffKind::Unstaged {
            let old = hunk.old_start - i64::from(hunk.old_count > 0);
            (old, old + delta)
        } else {
            let new = hunk.new_start - i64::from(hunk.new_count > 0);
            (new + delta, new)
        };
        if old_cursor < 0 || new_cursor < 0 { return Err(Error::Invalid("invalid selected hunk range".into())); }
        let old_start = old_cursor + i64::from(old_count > 0);
        let new_start = new_cursor + i64::from(new_count > 0);
        out.extend_from_slice(format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@\n").as_bytes());
        for (prefix, line) in lines {
            out.push(prefix);
            out.extend_from_slice(&line.content);
            out.push(b'\n');
            if line.no_newline { out.extend_from_slice(b"\\ No newline at end of file\n"); }
        }
        delta += if kind == DiffKind::Unstaged { new_count - old_count } else { old_count - new_count };
    }
    Ok(out)
}

fn opposite_header(line: &[u8], from: &[u8], to: &[u8], old: u8, new: u8) -> Result<Vec<u8>, Error> {
    let mut value = line.strip_prefix(from).ok_or_else(|| Error::Invalid("invalid file header".into()))?.to_vec();
    let pos = usize::from(value.first() == Some(&b'"'));
    if value.get(pos) != Some(&old) || value.get(pos + 1) != Some(&b'/') { return Err(Error::Invalid("unsupported diff path prefix".into())); }
    value[pos] = new;
    let mut result = to.to_vec();
    result.extend_from_slice(&value);
    Ok(result)
}

fn validate_path(path: &Path) -> Result<(), Error> {
    if path.as_os_str().is_empty() || !path.components().all(|part| matches!(part, Component::Normal(_))) {
        return Err(Error::Invalid("path must be a nonempty repository-relative file path".into()));
    }
    Ok(())
}
fn root(repo: &Path) -> Result<std::path::PathBuf, Error> {
    working_tree(repo).map_err(|e| match e { ActionError::Preflight(s) | ActionError::Git(s) => Error::Git(s), other => Error::Invalid(format!("{other:?}")) })
}
fn git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_COMMON_DIR").env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_LITERAL_PATHSPECS").env_remove("GIT_GLOB_PATHSPECS").env_remove("GIT_NOGLOB_PATHSPECS").env_remove("GIT_ICASE_PATHSPECS");
    cmd
}
fn diff_command(root: &Path, path: &Path, kind: DiffKind) -> Command {
    let mut cmd = git(root);
    cmd.args(["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-relative", "--src-prefix=a/", "--dst-prefix=b/"]);
    if kind == DiffKind::Staged { cmd.arg("--cached"); }
    let mut literal = OsString::from(":(top,literal)");
    literal.push(path);
    cmd.arg("--").arg(literal);
    cmd
}
fn diff(root: &Path, path: &Path, kind: DiffKind) -> Result<Vec<u8>, Error> {
    run(diff_command(root, path, kind), None)
}
fn diff_names(root: &Path, path: &Path, kind: DiffKind) -> Result<Vec<u8>, Error> {
    let mut cmd = git(root);
    cmd.args(["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-relative", "--name-only", "-z"]);
    if kind == DiffKind::Staged { cmd.arg("--cached"); }
    let mut literal = OsString::from(":(top,literal)");
    literal.push(path);
    cmd.arg("--").arg(literal);
    run(cmd, None)
}
#[cfg(unix)]
fn os_bytes(value: &OsStr) -> Result<Vec<u8>, Error> {
    use std::os::unix::ffi::OsStrExt;
    Ok(value.as_bytes().to_vec())
}
#[cfg(not(unix))]
fn os_bytes(value: &OsStr) -> Result<Vec<u8>, Error> {
    value.to_str().map(|s| s.as_bytes().to_vec()).ok_or_else(|| Error::Invalid("path cannot be represented as Git output".into()))
}
fn run(mut cmd: Command, input: Option<&[u8]>) -> Result<Vec<u8>, Error> {
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| Error::Git(e.to_string()))?;
    let writer = input.map(|bytes| {
        let mut stdin = child.stdin.take().expect("piped stdin");
        let bytes = bytes.to_vec();
        std::thread::spawn(move || stdin.write_all(&bytes))
    });
    let output = child.wait_with_output().map_err(|e| Error::Git(e.to_string()))?;
    if let Some(writer) = writer {
        let written = writer.join().map_err(|_| Error::Git("Git input writer failed".into()))?;
        if output.status.success() { written.map_err(|e| Error::Git(e.to_string()))?; }
    }
    if !output.status.success() { return Err(Error::Git(format!("Git failed ({}): {}", output.status, String::from_utf8_lossy(&output.stderr).trim()))); }
    Ok(output.stdout)
}
