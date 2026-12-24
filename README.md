# Git Fleet Manager

Git Fleet Manager helps you monitor and manage a collection of local Git
repositories. Use one of the terminal apps or build your own tools with the
Rust libraries.

## Choose a terminal app

Install Git and Rust 1.85 or later on a Unix system. Follow the setup and
usage instructions for the app you need:

- [fleet-dash](apps/fleet-dash/README.md) — watch repository and worktree
  status, review changes and track coding agents.
- [Lazyfleet](apps/lazyfleet/README.md) — browse repositories and run Git
  actions.

## Rust libraries

| Library | Purpose |
| --- | --- |
| `fleet-core` | Discover and inspect repositories without modifying them. |
| `fleet-actions` | Run Git actions that change repository state. |
| `fleet-watch` | Monitor changes and flag stale results. |
| `fleet-metadata` | Store user metadata and track which repositories are present. |

## How discovery works

A fleet root is a directory with a unique, non-empty ID and its own scan
settings. After resolving symlinks, no two roots can point to the same
location or contain one another. The root ID and the path relative to that
root identify each repository. See the [decision on fleet boundaries and
identity](docs/adr/0001-fleet-boundaries-and-identity.md) for details.

`fleet-core` checks each root at depth zero and searches down to the configured
maximum depth. It skips hidden and explicitly excluded child directories,
directory symlinks and other filesystems. Filesystem boundary checks require
Unix. On other platforms, discovery returns an unsupported-operation error.

The scan looks for working trees, not bare repositories. It stops descending
when it finds a repository candidate, so it won't discover nested repositories
or submodules inside that checkout.

When scanning multiple roots, the caller sets one positive worker limit for
all repository inspections. Each worker runs one Git query at a time. Results
are sorted by root ID, then by relative path.

## Interpreting incomplete results

Git and filesystem queries run separately, so results can reflect different
points in time. A failed query doesn't mean a field is empty or a working
tree is clean.

If a refresh fails, `fleet-watch` can keep the previous summary, mark it as
stale and report the error. `fleet-metadata` doesn't mark a repository as
missing if the scan is incomplete or can't be compared with the previous scan.

## Licence

You can redistribute and modify Git Fleet Manager, including both terminal
apps and all four Rust libraries, under the [GNU General Public License](LICENSE),
version 3 or (at your option) any later version (`GPL-3.0-or-later`).
Git Fleet Manager comes without any warranty.

## Acknowledgements

Git Fleet Manager builds on code from two open-source projects:

- [LazyGit](https://github.com/jesseduffield/lazygit), by Jesse Duffield and
  contributors. See the [MIT licence and copyright notice](THIRD_PARTY_NOTICES.md#lazygit).
- [Zed](https://github.com/zed-industries/zed), by Zed Industries, Inc. and
  contributors. See [Zed's component licences](THIRD_PARTY_NOTICES.md#zed).
