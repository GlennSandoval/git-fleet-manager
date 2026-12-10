use std::io;
use std::path::Path;
use std::process::Command;

use crate::git::output;

/// A local tag and the objects it references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// Tag name relative to `refs/tags/`.
    pub name: String,
    /// Object ID stored in the tag ref.
    pub object_id: String,
    /// Target of an annotated tag object; `None` for a lightweight tag.
    pub target_id: Option<String>,
}

/// List local tags in refname order, without contacting remotes.
///
/// Annotated tags may point to objects other than commits. Git failures and
/// invalid or non-UTF-8 ref names return an error.
pub fn tags(path: impl AsRef<Path>) -> io::Result<Vec<Tag>> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path.as_ref()).args([
        "for-each-ref", "--sort=refname", "--format=%(refname)%00%(objectname)%00%(*objectname)", "refs/tags/",
    ]).env("GIT_TERMINAL_PROMPT", "0");
    let bytes = output(&mut command, "for-each-ref")?;
    if !bytes.is_empty() && !bytes.ends_with(b"\n") { return Err(invalid()); }
    let text = std::str::from_utf8(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    text.lines().map(|line| {
        let mut fields = line.split('\0');
        let name = fields.next().and_then(|name| name.strip_prefix("refs/tags/"))
            .filter(|name| !name.is_empty()).ok_or_else(invalid)?;
        let object_id = fields.next().filter(|id| !id.is_empty()).ok_or_else(invalid)?;
        let target_id = fields.next().ok_or_else(invalid)?;
        if fields.next().is_some() { return Err(invalid()); }
        Ok(Tag {
            name: name.to_owned(),
            object_id: object_id.to_owned(),
            target_id: (!target_id.is_empty()).then(|| target_id.to_owned()),
        })
    }).collect()
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Git tag data")
}
