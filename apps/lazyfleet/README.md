# Lazyfleet

Lazyfleet is a terminal demo of what you can build with the Git Fleet Manager
Rust libraries. It shows how to browse a fleet of local repositories and run
selected Git actions. It isn't intended to be a full-featured Git client.

## Get started

Install Rust and Git, then run Lazyfleet from the workspace root:

```sh
cargo run -p lazyfleet
```

Alternatively, install it with:

```sh
cargo install --path apps/lazyfleet
```

On first launch, enter a stable ID, directory, maximum search depth and
comma-separated excluded directory names for your first root. Press `a` to add
another root. Press `?` for keyboard help.

Use Tab to switch panes, `/` to search, `r` to refresh and `q` to quit. In the
repository pane, use Left and Right to change detail sections and Up and Down
to scroll. Press `x` to open actions for the selected repository.

## Working with repositories

Lazyfleet discovers repositories under the configured roots and displays their
status and details. It updates fleet information as repositories change and
shows stale observations and discovery errors. Discovery errors can mean the
repository list is incomplete.

Available actions include fast-forward pull, branch deletion, staging and
unstaging files or selected lines and hunks, commits, checkout, stash creation
and application, and non-force push. Mutations show their target and require
confirmation. Clean preview lists untracked, non-ignored files; it does not
delete them. Stash pop and drop are not supported.

Git hooks and credential helpers can have side effects. Failed operations can
leave partial changes, including conflicts or remote updates. Check the result
before retrying.

## Configuration

Lazyfleet stores configuration in `$XDG_CONFIG_HOME/lazyfleet/config.toml`, or
`~/.config/lazyfleet/config.toml` if `XDG_CONFIG_HOME` is unset. Root paths and
exclusions in this file must be UTF-8.

Before deleting branches, add a top-level `protected_branches` array:

```toml
protected_branches = ["main", "release"]
```

List every branch that must be protected; Lazyfleet does not infer protected
names. An explicitly empty array permits deletion of any branch that passes
Git's safety checks.
