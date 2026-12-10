# Git Fleet Manager

Git Fleet Manager is a Rust workspace for building tools that monitor and
manage fleets of Git repositories. It aims to provide a reusable library for
working with multiple repositories, so applications can share fleet-level Git
capabilities rather than implement them independently.

The project is intended for developers and teams who work across many local
repositories. Potential uses include discovering repositories, inspecting
working-tree and branch status, tracking activity, and supporting Git
operations across a fleet. Command-line tools, terminal interfaces, dashboards,
and services are examples of applications that could be built on the library.

## Project status

This workspace is at an early stage. `crates/fleet-core` provides local
repository discovery and queries for working-tree status and diffs, HEAD,
local branches, commit history, stashes, remotes, upstream divergence, and
tracked paths.
Fleet scans also collect per-repository commit activity, branches, remotes,
stash counts and upstream information, retaining individual query failures.
`scan_roots` validates multiple configured roots and identifies each discovered
repository by its root ID and native root-relative path.
Discovery and shallow browsing share depth and exclusion rules, skip directory
symlinks and filesystem boundaries, and report inaccessible paths. Filesystem
boundary checks are supported on Unix; other platforms return an unsupported
error rather than silently crossing a boundary.
`analyse_branches` reports branch age, policy-defined default and protected
names, and merge state relative to the first available configured default.
Missing defaults and inconclusive shallow history produce an unknown state;
analysis does not recommend or perform deletion.
`Snapshot` resolves a revision once and browses trees and bounded file contents
at that commit, independently of subsequent ref or working-tree changes.
`query_activity` filters non-merge commits reachable from all refs by exact
author email and committer time. It reports errors instead of presenting
shallow or otherwise incomplete history as complete.
`fleet-watch` provides live fleet monitoring separately from the read-only
core, with filesystem notifications and periodic reconciliation. Retained
summaries are marked stale when refresh or discovery fails.
`fleet-metadata` stores user metadata separately from core and reconciles
repository presence against discovery scope. Incomplete or incomparable
discovery leaves absence unknown rather than marking repositories missing.
`fleet-actions` isolates mutating operations from the read-only core. Pulls
require a clean working tree and configured upstream; branch deletion respects
the caller's protected-name policy and Git's non-force checks. Applications
must obtain confirmation before mutations. Actions report each repository's
outcome independently; preflight checks cannot prevent concurrent changes.
Clean preview lists untracked, non-ignored files without deleting them.
Single-repository workflows also support file and selected-line or hunk
staging and unstaging, commits, local branch checkout, stash creation and
application, and non-force push. Selection previews detect stale diffs but
cannot lock out concurrent writers; unsupported partial diffs require whole
file operations. Stash application uses an immutable object ID; pop and drop
are not offered because concurrent reflog changes can change their target.
Git failures can leave partial effects, including conflicts or remote updates.
Run `cargo run -p lazyfleet` to configure discovery roots and browse results.
On first run, enter a stable root ID, directory, maximum depth and
comma-separated excluded directory names. Press `a` to add another root,
`r` to refresh, `/` to search, Tab to switch panes and `q` to quit. Fleet
state updates through `fleet-watch`; stale observations and errors are shown.
In the repository pane, Left and Right change detail sections and Up and Down
scroll. Details load separately for the selected repository; `r` reloads them.
Press `?` for keyboard help and `x` for actions on the selected repository.
Actions include fast-forward pull, safe branch deletion, clean preview, file or
selected hunk and line staging, commits, checkout, stash push and apply, and
non-force push. Mutations show the target and require confirmation. Clean
preview does not delete files. Stash pop and drop are not supported.

Install Rust and Git, then run `cargo install --path apps/lazyfleet` from the
workspace root, or use `cargo run -p lazyfleet`. Lazyfleet is inspired by
[Lazygit](https://github.com/jesseduffield/lazygit), but focuses on fleets and
does not offer feature parity.

Before deleting branches, add a top-level `protected_branches` array to the
configuration, for example `protected_branches = ["main", "release"]`.
List every branch that must be protected; none are inferred. An explicitly
empty array permits deletion of any branch that passes Git's safety checks.
Git hooks and credential helpers can have side effects, and failed operations
can leave partial changes. Check the result before retrying.
Configuration is stored
in `$XDG_CONFIG_HOME/lazyfleet/config.toml`, or
`~/.config/lazyfleet/config.toml` when `XDG_CONFIG_HOME` is unset. Root paths
and exclusions in the configuration must be UTF-8; discovered repository
identities retain native paths. Discovery errors indicate incomplete results.
`apps/fleet-cli` does not yet provide fleet management commands. The earlier
`git-monitor/git-fleet-manager` proof of concept explores additional
capabilities, but its features and interfaces should not be assumed to exist
in this workspace.

## Planned fleet scan contract

This section specifies the target contract for fleet APIs. `fleet-core` does
not yet implement all of it. CLI, terminal
UI, dashboard and service consumers should be able to use the same scan
results without depending on presentation or storage.

### Roots and identity

A fleet configuration contains one or more roots, each with a unique,
non-empty, persistent caller-supplied ID and a directory path. Validate the
whole configuration before scanning: reject duplicate IDs, invalid or
non-directory paths, and roots whose canonical paths are equal or nested.
Canonicalise root paths before comparing them. A configuration error fails
the request without presenting a partial fleet as a successful scan.

A repository identity is the pair of root ID and root-relative repository
path, represented losslessly using native path components; the empty relative
path identifies a repository at the root itself. The pair, not a display name,
remote URL, Git directory, or commit, is the identity. Linked worktrees at
different paths therefore have different identities. IDs survive rescans and
moving a root directory if its ID and relative paths stay the same. Renaming or
moving a repository within or between roots, or changing a root ID, produces a
new identity; no automatic rename matching or metadata transfer is implied.
Callers must preserve root IDs across configuration changes. This is a
location identity, not proof that the same repository still occupies a path.

### Discovery scope

Each root has an explicit maximum depth and exclusion policy. The root is
depth zero and is checked even if its name is hidden or excluded. Check
directories through the maximum depth, inclusive. A `.git` directory or file
marks a candidate worktree; inspection validates it. Stop descending at a
candidate, so nested repositories and submodules below it are outside the
scan. Bare repositories are outside this discovery contract.

Skip hidden child directories and caller-specified exact directory names at
any depth; names are native filesystem names, not globs or paths. Do not follow
child directory symlinks or cross filesystem boundaries. A root path may
itself resolve through a symlink during canonicalisation. Report failures to
inspect entries, including broken symlinks, with their paths; a deliberately
excluded entry is not a failure. Shallow browsing uses the same policy and
reports direct child directories as candidates, ordinary directories,
excluded entries, or inaccessible entries. It does not traverse candidates,
excluded paths, symlinks, or filesystem boundaries, and returns no children
at the depth limit.

Completeness is relative to the recorded roots and policies, not the whole
filesystem. Paths outside that scope, including excluded, depth-limited and
repository-descendant paths, cannot be inferred absent. A traversal error
makes the affected path and its descendants non-authoritative; if an entry
cannot be named, its parent subtree is non-authoritative. A changed discovery
policy does not prove that newly excluded repositories were deleted.

### Summaries and failures

A scan result identifies its roots and discovery policy, scan start and finish
times, discovered repository identities, and path-scoped discovery and
inspection errors. Each discovered candidate has an outcome even when
inspection fails. Successful summary fields comprise:

- Identity, root-relative and resolved working-tree paths, and a display name.
- HEAD state (branch, detached commit, or unborn branch) and working-tree
  staged, unstaged and untracked status.
- Latest commit ID, message, author and commit time; total commits and
  contributor count reachable from HEAD; and timestamped activity buckets.
- Local branch information, including current branch and last commit time;
  configured remotes and their URLs; stash count; and upstream identity and
  ahead/behind counts when an upstream exists.

Activity buckets must include their time boundaries and counting rules; branch
age and staleness require an explicit reference time and threshold. Commit and
contributor counts must state their revision and merge/author rules. An
unborn HEAD has no latest commit and no reachable commits; a detached HEAD
has no current branch; no upstream or remote is a valid absence. These are
distinct from an unavailable field. Do not replace a failed query with clean
status, zero counts, empty strings or an absent upstream.

Represent each independently collected field or coherent field group as a
value, a valid absence, or a failure with its operation and error. Preserve
successful fields when another query fails and mark the repository summary
incomplete. An inspection failure does not erase the discovered identity.
Discovery failures affect membership completeness; inspection failures affect
summary completeness, not proof that the candidate was discovered. Results
are read-only observations: separate Git and filesystem operations are not an
atomic snapshot and may observe concurrent changes.

### Freshness, refresh and concurrency

One-shot scans return observations with their collection time. A refresh layer
may retain a previous value after a failed refresh, but must identify it as
stale, retain its original observation time, and report the refresh failure.
Never label retained data as freshly collected. Reconciliation may mark a
previously known repository missing only when its location was covered by a
successful, comparable discovery scope; errors or policy changes that exclude
that location are not evidence of deletion.

Bound concurrent repository inspection by a caller-configured non-zero worker
limit; each worker runs at most one Git operation at a time. The limit applies
across all roots of one scan, not separately per root. Result ordering must be
deterministic regardless of completion order, using root ID and relative path;
errors carry enough root, path and operation context to identify their scope.
Neither concurrency nor a successful scan implies an atomic fleet snapshot.
Overlapping refreshes must not let an older observation overwrite a newer one.

### Crate boundaries and open decisions

`fleet-core` owns the read-only, in-process discovery, inspection and result
contracts, including bounded one-shot scans and inspection of known paths. It
must not require a UI, database, network service or background runtime.
Applications own presentation and configuration. Live watching, scheduling,
reconciliation and stale-result retention belong in a separate orchestration
layer built on core; persistent user metadata belongs in a separate storage
layer keyed by repository identity. Those layers may be crates or application
components; their exact APIs and dependencies remain open.

The exact summary types, activity bucket defaults and counting rules, branch
staleness policy, serialisation of native paths, filesystem-boundary support on
each platform, and watcher and storage implementations remain to be decided
by the corresponding implementation work. An implementation must expose any
platform limitation rather than silently claiming a boundary was enforced.
The proof of concept informs these choices but is not an API compatibility
requirement.
