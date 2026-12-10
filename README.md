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
`apps/fleet-cli` does not yet provide fleet management commands. The earlier
`git-monitor/git-fleet-manager` proof of concept explores additional
capabilities, but its features and interfaces should not be assumed to exist
in this workspace.
