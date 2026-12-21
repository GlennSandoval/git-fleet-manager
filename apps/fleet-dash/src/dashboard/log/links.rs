use std::{
    io::Write,
    ops::Range,
    process::{Command, Output, Stdio},
    sync::Arc,
    thread,
};

use pulldown_cmark::{Event, Options, Parser, Tag};
use ratatui::layout::Rect;

use super::super::diff::ansi_line;

pub(super) struct Link {
    pub row: usize,
    columns: Range<usize>,
    pub url: Arc<str>,
}

impl Link {
    pub fn visible(&self, body: Rect, top: usize, left: u16) -> Option<Rect> {
        let left = usize::from(left);
        let start = self.columns.start.max(left);
        let end = self.columns.end.min(left + usize::from(body.width));
        (start < end).then(|| {
            Rect::new(
                body.x + (start - left) as u16,
                body.y + (self.row - top) as u16,
                (end - start) as u16,
                1,
            )
        })
    }
}

// Leaf preserves invisible separators but does not export link destinations.
const START: &str = "\u{2063}\u{2063}";
const END: &str = "\u{2064}\u{2064}";
const OSC: &str = "\x1b]8;";

fn web(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !rest.is_empty()
        && !rest.starts_with(['/', '?', '#'])
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub(super) fn render_leaf(mut command: Command, source: &str) -> Option<(Output, Vec<String>)> {
    if source.contains(START) || source.contains(END) {
        return None;
    }
    let mut targets = Vec::new();
    let mut marked = String::new();
    let mut offset = 0;
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        if let Event::Start(Tag::Link { dest_url, .. }) = event {
            if web(&dest_url) && range.start >= offset {
                marked.push_str(&source[offset..range.start]);
                marked.push_str(START);
                marked.push_str(&source[range.clone()]);
                marked.push_str(END);
                targets.push(dest_url.into_string());
                offset = range.end;
            }
        }
    }
    let input = if targets.is_empty() {
        source
    } else {
        marked.push_str(&source[offset..]);
        &marked
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input.as_bytes()));
        let output = child.wait_with_output().ok()?;
        writer.join().ok()?.ok()?;
        Some((output, targets))
    })
}

pub(super) fn extract(text: String, leaf: Option<&[String]>) -> Option<(String, Vec<Link>)> {
    let marker = if leaf.is_some() { START } else { OSC };
    if !text.contains(marker) && !text.contains(END) {
        return Some((text, Vec::new()));
    }
    let mut visible = String::with_capacity(text.len());
    let mut links = Vec::new();
    let mut active: Option<Arc<str>> = None;
    let mut index = 0;
    for (row, line) in text.split_inclusive('\n').enumerate() {
        let mut rest = line.trim_end_matches('\n');
        let mut col = 0;
        loop {
            let delimiter = if leaf.is_some() && active.is_some() {
                END
            } else {
                marker
            };
            let (part, next) = rest
                .split_once(delimiter)
                .map_or((rest, None), |(a, b)| (a, Some(b)));
            visible.push_str(part);
            if next.is_some() || active.is_some() {
                let end = col + ansi_line(part).width();
                if let Some(url) = &active {
                    if end > col {
                        links.push(Link {
                            row,
                            columns: col..end,
                            url: url.clone(),
                        });
                    }
                }
                col = end;
            }
            let Some(next) = next else { break };
            if let Some(targets) = leaf {
                if active.take().is_none() {
                    active = Some(Arc::from(targets.get(index)?.as_str()));
                    index += 1;
                }
                rest = next;
            } else {
                let end = next.find(['\x07', '\x1b'])?;
                let (_, url) = next[..end].split_once(';')?;
                active = web(url).then(|| Arc::from(url));
                rest = next[end..]
                    .strip_prefix('\x07')
                    .or_else(|| next[end..].strip_prefix("\x1b\\"))?;
            }
        }
        if line.ends_with('\n') {
            visible.push('\n');
        }
    }
    if active.is_some()
        || leaf
            .is_some_and(|t| index != t.len() || visible.contains(START) || visible.contains(END))
    {
        return None;
    }
    Some((visible, links))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_labels_wrap_and_clip_independently() {
        let targets = ["https://one.test".into(), "http://two.test".into()];
        let text = format!("界{START}same{END} {START}sa\nme{END}");
        let (text, links) = extract(text, Some(&targets)).unwrap();
        assert_eq!(text, "界same sa\nme");
        assert_eq!(links[0].columns, 2..6);
        assert_eq!(&*links[0].url, targets[0]);
        assert_eq!(&*links[2].url, targets[1]);
        let body = Rect::new(3, 4, 1, 2);
        assert_eq!(links[2].visible(body, 1, 1), Some(Rect::new(3, 4, 1, 1)));
        assert_eq!(links[2].visible(body, 1, 2), None);
    }

    #[test]
    fn glow_keeps_styles_but_only_web_links_are_active() {
        let text = "\x1b]8;;file:///tmp/a\x07bad\x1b]8;;\x07 \x1b]8;id=1;https://example.org\x1b\\\x1b[1mok\x1b[m\x1b]8;;\x1b\\";
        let (visible, links) = extract(text.into(), None).unwrap();
        assert_eq!(visible, "bad \x1b[1mok\x1b[m");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].columns, 4..6);
        assert_eq!(&*links[0].url, "https://example.org");
    }
}
