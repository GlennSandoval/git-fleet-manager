# fleet-dash

Watch Git repositories, review diffs and track coding agents in a terminal
pane beside your editor or agent.

## Get started

Install Git and Rust 1.85 or later on a Unix system. From the workspace root,
run the following command to watch repositories under `~/repos`:

```sh
cargo run -p fleet-dash -- ~/repos
```

To run it from anywhere, use `cargo install --path apps/fleet-dash`. With no
arguments, `fleet-dash` watches the current directory. Pass one or more
non-overlapping directories to watch other roots. With multiple roots, the
number before each repository name is the root's position on the command line.
Use `--depth N` to change the search depth (default `2`, root `0`).

The dashboard watches for changes and rescans every 30 seconds. Press `r` to
request a local scan without forcing a fetch, or `q` to quit.

## Automatic fetching

By default, `fleet-dash` runs `git fetch --all` in the background when it
discovers a repository with a remote and every 15 minutes afterwards. This
updates remote-tracking refs without pulling changes into the working tree or
overwriting `FETCH_HEAD`. Fetches can contact the network and run configured
Git helpers, so watch only repositories you trust. If a fetch fails, select
the repository to see the warning. The dashboard retries on the next interval.

## Configuration

Create `~/.config/fleet-dash/config.toml` to override any of these defaults.
The file is optional. Restart `fleet-dash` after editing it. Invalid settings
prevent startup.

```toml
auto_fetch = true
fetch_interval_minutes = 15
rex_integration = true
rex_scope = "all"
render_markdown = true
open_links = "auto"
difftastic = true
```

Set `auto_fetch = false` to monitor local changes without fetching. To change
the fetch interval, set `fetch_interval_minutes` to a positive whole number.

## Repositories and worktrees

For each repository it finds, `fleet-dash` also watches registered Git
worktrees inside any watched root, even in hidden or nested directories or
beyond `--depth`. Each checkout has its own row in Repositories. Select that
row to inspect its files, diffs and history or open LazyGit there. Checkouts
of the same repository share one automatic fetch schedule.

Stale repositories appear first, then dirty working trees, then clean trees
with outgoing or incoming commits. `↑` and `↓` count commits ahead of and
behind the locally known upstream. `none` means there is no upstream. Stale
rows may show older data and do not count towards the dirty total.

Click a repository row to select it. Use the mouse wheel over the repository
list to change the selection or over the files to select a changed file.

## Search and quick filters

Press `/` to search by repository name, full path or current branch. Matches
update as you type and ignore case. Press Enter to keep the search or Esc to
cancel the edit.

Press `f`, then choose a quick filter:

| Key | Show repositories with |
| --- | --- |
| `d` | Staged, unstaged or untracked files |
| `a` | Commits ahead of upstream |
| `b` | Commits behind upstream |
| `v` | Diverged branches (both ahead and behind) |
| `r` | Activity in the last 24 hours |
| `u` | Unseen local changes |
| `g` | Coding agents detected through Rex |
| `c` | No quick filter (keep the search) |

Quick filters exclude stale repositories. Choose the same filter again to
turn it off, or press Esc to dismiss the menu. Search and the quick filter
apply together. Press Esc in Repositories with no diff open to clear both.
Hidden repositories still receive monitoring updates and automatic fetches.

## Recent activity and unseen changes

When a repository changes, its name lights up in cyan for five seconds and
`now` appears on the right. The highlight fades, and the age updates in
seconds, minutes or hours for up to 24 hours. Rows stay in place.

These indicators track local activity since startup: branch switches, changes
to `HEAD` or file status, and saves to already modified or untracked files.
Rescanning alone does not count. The Recent filter also includes repositories
whose `HEAD` commit was authored in the last 24 hours, even before startup.

A blue dot to the left of a checkout marks local activity since you last
selected it in this session. Files already dirty at startup do not count.
Press `n` for the next marked checkout or `N` for the previous one. Both
wrap around the list and respect your search and quick filter.

Selecting a checkout clears its dot. Changes to the selected checkout count
as seen. Live search previews do not clear dots until you press Enter.
With the Unseen filter (`f` then `u`), the selected checkout stays visible
until you move to another one.

## Layouts and navigation

In wide mode, the left column shows the fleet and the selected repository's
files. In the right pane, Log shows recent commits and Stash lists stashes
newest first. Worktrees lists registered paths and branches, or a short commit
ID for a detached `HEAD`. `*` marks the selected checkout. Missing checkouts
and those outside watched roots appear as `[not watched]`. To monitor an
external checkout, include its directory as another root at startup.

Press `l` (lowercase L) to cycle through wide, compact and split layouts.
Compact mode stacks Repositories, Files and the tabbed pane from top to bottom.
Split mode puts Repositories on the left third of the top row and Files on
the right two thirds. The tabbed pane spans the full width below them.
Narrow or short terminals always use compact mode. When you enlarge the
terminal, the dashboard restores your choice for this session.

Press Tab to cycle through visible panes, or press `1` for Repositories,
`2` for Files or `3` for the tabbed pane or an open Diff. The green border
marks the focused pane. The selected tab stays green when you move focus away.
Tabs without content are greyed out. Agents is available when Rex detects
an agent in the selected checkout or another monitored worktree of the same
repository. Narrow panes hide Agents when empty. At the smallest widths,
Stash and README shorten to St and MD to make room for Agents. If the
selected tab becomes unavailable, Log opens.

Click an available tab or, with the pane focused, press `[` or `]` to move
between available tabs. Scroll README, Worktrees or Agents with the mouse
wheel, `j`/`k`, the down and up arrows, or Page Down/Page Up. Use the left
and right arrows to scroll horizontally in any tab except Stash.
In other panes, `[` and `]` select the previous or next file. Use `j`/`k` or
the down and up arrows to move through repositories or files. Switching
focus leaves the diff open.

Press `-` to collapse the focused Repositories or Log pane and `+` to expand
it, or click `[-]` or `[+]` in its top-right corner. Collapsed Repositories shows
only the selected repository and locks the selection. Collapsing Log closes
any open diff and shows only the latest commit. Expand Log to use its tabs
or open a diff again.

The Repositories and Files borders show the selected row and total, for
example `3 of 12`. A `▐` on the right border shows your scroll position in
a list or diff when there are more rows than fit on screen.

## Review file changes

Click a file or press Enter to open its diff in the tabbed pane. Use `[`/`]`
or click another file to switch diffs. Staged rows compare the index with
`HEAD`; unstaged rows compare the working tree with the index. A file
can appear in both groups. Deleted files show removed lines, and untracked
files show additions without staging them. Git may show a summary for binary
files. Scroll with the wheel, or focus the diff and use `j`/`k` or Page Up/Page
Down. Use the left and right arrows to pan across long lines. Press Esc to
close the diff. With no diff open, Esc returns to Repositories from Files
or the tabbed pane.

By default, `fleet-dash` checks whether `difft -V` identifies Difftastic on
your `PATH` at startup. If so, it shows inline Difftastic diffs. Otherwise,
or if Difftastic fails, it shows Git's standard diff.

Set `difftastic = false` to skip detection and always use Git's diff.

If `fleet-dash` detects `lazygit` on startup, press `g` to open LazyGit
full-screen in the selected repository. Quit LazyGit (`q` by default) to
return to the dashboard and refresh repository status.

## Read repository documentation

README shows the working tree's root `README.md` if present.
`fleet-dash` tries `leaf`, then `glow`, then `bat` on your
`PATH`. Leaf and Glow render Markdown, while bat highlights the Markdown
source. If none works, the tab shows plain text. Set `render_markdown = false`
to skip all three tools and always show plain text.

When Leaf or Glow renders the README, left-click an underlined HTTP or HTTPS
link. By default (`open_links = "auto"`), local clicks open the default
browser. If a single remote Rex app is connected, the link opens on that
device instead. This requires Remote Control on the Rex client.

In SSH sessions, when the destination is ambiguous, or when Rex cannot open
the link, the dashboard shows the URL instead. Press Esc to close it.

Set `open_links = "never"` to always show URLs, or `open_links = "always"`
to open the browser on the machine running `fleet-dash`, even when connected
remotely.

## Resume the dashboard in Rex

When the Rex server restarts, it can reopen `fleet-dash` in the same working
directory with the original arguments. The dashboard rescans the repositories
and uses your current configuration, including automatic fetching. It starts
with the default view, not the previous selection, filters or diff.

Rex requires a [trust rule](https://www.superlogical.com/rex/docs/customize/resume-rules).
For example, after installing `fleet-dash` with Cargo, add this rule to
`~/.config/rex/init.lua` to allow `fleet-dash` with no arguments when run
from `~/repos` or a directory below it:

```lua
rex.set("resume.trust.fleet-dash", {
  command = { os.getenv("HOME") .. "/.cargo/bin/fleet-dash" },
  dir = "~/repos",
})
```

Use the absolute path to your installed executable. If you run
`fleet-dash --depth 3 .`, add `"--depth", "3", "."` after the executable in
`command`. Match each argument exactly and trust only roots you control.
Run `rex config check`, then `rex config reload`.

Quit normally to clear the resume request. Set `rex_integration = false` to
disable both resume reporting and agent monitoring.

## Monitor coding agents with Rex

When Rex is available, `fleet-dash` checks local terminal panes across all
Rex sessions every three seconds. It uses process and program status metadata,
not terminal output. To limit monitoring to the current Rex session, set
`rex_scope = "session"` instead of `"all"` in the configuration file. To disable agent
monitoring, set `rex_integration = false`.

Repositories and Worktrees show detected coding agents beside the checkout
they’re running in. A pane in a nested worktree counts only towards that
worktree. If several agents share a checkout, the badge shows the number of
additional agents and the highest-priority state, in this order:
`✕` error, `▲` blocked, `✓` done, `◐` working, `○` idle
or `◇` detected without a reported state.

Open **Agents** to see individual coding agents for the selected checkout,
followed by those in its other monitored worktrees. Each entry shows the
agent, state, branch and process ID. When the agent reports them, you also
see the reason it’s blocked, progress, task title and status message. These
details come from Rex program status reports, not the agent’s conversation.

### Jump to an agent

Press `A` to select the next visible checkout with a blocked, failed or
finished agent. This changes the dashboard selection, not the focused Rex pane.

Press `G` in Repositories to focus the selected checkout’s agent in Rex.
If several agents are running there, `G` opens Agents instead. In Agents,
use `j`/`k`, the arrow keys or a click to select an agent, then press Enter
or `G` to focus its pane. The dashboard stays open in its original pane.

Jumping within the same Rex session needs no extra setup. Switching sessions
requires a single Rex app attached to the dashboard’s session with Remote
Control enabled. If Rex refuses the switch, the dashboard shows the error.
