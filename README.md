# Git Fleet Manager

Git Fleet Manager provides reusable Rust libraries for inspecting and managing
fleets of local Git repositories. Lazyfleet is a demonstration of what can be
built with those libraries: a terminal interface for browsing repositories and
running Git actions.

See the [Lazyfleet guide](apps/lazyfleet/README.md) for installation,
configuration and usage.

## Libraries

- `fleet-core` discovers and inspects repositories without modifying them.
- `fleet-actions` provides Git mutations separately from read-only queries.
- `fleet-watch` monitors fleet changes and identifies stale observations.
- `fleet-metadata` stores user metadata and reconciles repository presence.

## Technical details

A fleet root has a unique, non-empty ID, a directory and a discovery policy.
Roots must resolve to directories whose canonical paths are neither equal nor
nested. Repository identity is the root ID and native root-relative path; see
the [architecture decision](docs/adr/0001-fleet-boundaries-and-identity.md)
for its implications.

Discovery checks the root at depth zero and searches through the configured
maximum depth. It skips hidden child directories, excluded directory names,
directory symlinks and filesystem boundaries. It stops at repository
candidates, so nested repositories and submodules below them are outside the
scan; bare repositories are also outside its scope. Filesystem boundary checks
are supported on Unix; other platforms return an unsupported error.

Discovery errors and failed repository fields indicate incomplete results.
A failed query is not the same as an empty value or a clean working tree.
Results from separate Git and filesystem operations are not an atomic snapshot.
Monitoring can retain a previous summary after a failed refresh, but marks it
stale and reports the error. Metadata reconciliation does not treat incomplete
or incomparable discovery as proof that a repository is missing.

Multi-root scans share a caller-specified non-zero inspection worker limit and
return results in root ID and relative-path order. Each worker runs at most one
Git query at a time.
