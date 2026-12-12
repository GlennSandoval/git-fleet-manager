# Fleet boundaries and repository identity

## Context

Fleet consumers need to share repository observations without coupling Git
inspection to a particular interface, persistence mechanism or background
runtime. Repository metadata also needs an identity that remains stable when a
configured root moves.

## Decision

Keep discovery, read-only inspection and result contracts in `fleet-core`.
Keep Git mutations, live monitoring and persistent metadata in separate
libraries; applications own presentation and configuration. The core does not
require a UI, database, network service or background runtime.

Identify a repository by its configured root ID and native root-relative path,
not by its display name, remote URL, Git directory or commit. Callers must keep
root IDs stable. A repository at the root has an empty relative path.

## Consequences

A root can move without changing its repository identities, provided its ID and
relative paths stay the same. Moving or renaming a repository within or between
roots, or changing a root ID, creates a new identity; metadata is not
transferred automatically. Linked worktrees at different paths have distinct
identities. An identity describes a location, not proof that the same repository
still occupies it.

The separate libraries allow consumers to use read-only inspection without
adopting monitoring, storage or mutation capabilities. They must compose those
capabilities when needed.
