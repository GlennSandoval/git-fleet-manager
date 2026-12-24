# Agent verification improvement plan

## Goal

Make hard-to-test behaviour observable to coding agents, starting with
Lazyfleet's terminal experience and Git action safety. Agents should be able to
select meaningful checks, inspect failures, and state what their evidence does
and does not prove.

Use both scenario-to-check guidance and targeted automation. Add a shared
harness only where repeated setup or verification justifies its maintenance.

## Existing foundations

- Ratatui's `TestBackend` checks rendered setup prompts and validation messages
  and exercises drawing at small terminal sizes.
- Action UI tests send key events directly to the action handler. They check
  confirmation text, an unchanged index after cancellation, and the expected
  index changes after staging and unstaging selected changes.
- Terminal guard tests use a fake control to check setup and restoration.
- Git action workflow tests exercise real operations, including preservation of
  unstaged changes, checkout rejection and non-fast-forward push rejection
  against a local bare remote.

None of these checks launches Lazyfleet in a running terminal. The cancellation
test checks the index, not the working tree or refs.

This is an initial inventory, not a complete coverage audit.

## Work in order

1. **Inventory scenarios and coverage.** Map existing tests against terminal
   rendering, live keyboard interaction, action confirmation, cancellation,
   failure and resulting Git state. Identify a meaningful gap without
   duplicating existing tests.
2. **Establish safe disposable environments.** Isolate temporary repositories,
   application configuration and home directories, and Git configuration. Use
   local-only remotes when needed and disable interactive prompts. Ensure
   cleanup and provide useful failure diagnostics. Git hooks and credential
   helpers can have side effects, so disposable repositories alone are not
   sufficient isolation if Git inherits external configuration. Use real user
   repositories only for explicitly requested manual investigation.
3. **Prove one end-to-end scenario.** After the inventory, choose a gap and
   launch Lazyfleet in a PTY against a disposable repository. A candidate is to
   navigate to an action and cancel it. Check the visible confirmation and
   cancellation path, then verify that the index, working tree and refs are
   unchanged. Use bounded waits and capture terminal output on failure.
4. **Fill screen-rendering gaps.** Use the existing Ratatui test backend where
   the inventory finds important states not covered by rendering assertions,
   such as action confirmation or failure messages. Assert user-visible meaning
   rather than complete screens where possible. Screen checks and live-terminal
   checks provide different evidence; neither replaces the other.
5. **Expand live coverage by risk.** Verify the intended Git state after a
   successful mutation and check affected Git state after a rejected or failed
   action. Check that unrelated staged and unstaged work is preserved where
   expected. Use local bare remotes for push scenarios instead of network
   services. Retain lower-level tests where they provide faster, more precise
   evidence.
6. **Create an agent verification map.** For each change type, identify focused
   checks, prerequisites, what each check proves and misses, and when to use a
   live PTY scenario or a broader check. Automate repetitive setup where the
   initial scenario demonstrates a need.

## Success criteria

- An agent can independently run a documented, isolated terminal scenario and
  inspect actionable evidence when it fails.
- At least one cancellation or rejection path proves the repository remained
  unchanged, and one successful mutation proves the intended Git state.
- Agents can distinguish screen-rendering checks from live-terminal checks and
  report the limits of either.
- The standard workflow avoids real user repositories, configuration and
  network remotes by default.

## Open choices

Select the PTY tooling and first end-to-end scenario after the coverage
inventory. Assess whether a reusable harness is warranted from the setup and
failure diagnostics needed by that scenario.
