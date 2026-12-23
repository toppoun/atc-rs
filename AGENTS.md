# AGENTS.md

## Project and implementation

atc-rs is a Rust CLI/TUI for AtCoder workflows. Windows and macOS are the
primary platforms. Prioritize correctness, predictable user-visible behavior,
and filesystem safety. Protect user files and credentials.

Read the actual implementation before proposing or changing architecture.
Establish behavior from the current source and relevant tests. Do not infer it
from documentation, tests, or old prompts alone when the source can answer.
Prefer small changes that reuse existing abstractions. Add an abstraction only
when it clearly reduces duplication or enforces an important contract.

## Working tree safety

Before editing, inspect `git status`, distinguish existing changes from task
changes, and preserve unrelated work. Do not commit, push, stash, reset, restore,
checkout, discard, or otherwise remove existing changes unless the user
explicitly authorizes the action.

## Commit messages

- Write commit messages in Japanese. Keep the existing `type:` prefix, such as
  `feat:` or `fix:`, in English.
- Make the subject say what changes, in words the user can understand from the
  log alone.
- Write the body in plain Japanese that is clear months later without reading
  the diff. Start with one or two sentences on what changed and whether the
  behavior the user sees changes. Then list the main points, up to about five,
  and the reason.
- Describe behavior, not implementation. Mention function or type names only
  when the reader needs them. Leave internal details to the code and docs.
- Omit the body when the subject alone is enough.
- Keep trailers such as `Co-Authored-By` unchanged.

## Task workflow in Notion

Specifications, plans, progress, and decisions live in Notion task pages.

- When given a task page, first read it and the shared instructions linked from
  it. Do only the phase that matches its current status.
- Never change a task's status. Only the user moves a task to the next phase.
- For a task whose status is 実装中, the user authorizes local commits of that
  task's changes after validation passes. This does not authorize pushing or
  any other action restricted above.
- Put lasting design and contracts in `docs/internal/`, and update them in the
  same commit as the code. Do not duplicate the same content in Notion and the
  repository; link to it instead.
- If documents disagree about current behavior, follow the source and tests,
  and report the mismatch.

## Filesystem, credential, and submission safety

- Do not weaken filesystem safety. Preserve existing safeguards for symlinks,
  reparse points, and non-regular files, along with no-clobber behavior and
  atomic file replacement. Protect user data and fail explicitly if proceeding
  would require an unsafe fallback.
- Check Windows and macOS filesystem and path behavior separately. Do not add
  platform-specific normalization merely to pass tests. Preserve `PathBuf`
  identity unless the product contract explicitly requires canonicalization.
- Do not expose Cookie values or other credentials in the UI, logs, errors,
  `Debug` output, or test failure messages.
- Preserve at-most-once submission by sending at most one POST per submission
  operation. Never resend automatically when acceptance is unknown.

## Process safety and experiments

These rules cover the commands you run, the development tools, and the tests.
The product's own contracts are in INVARIANTS.md.

- End, suspend, resume, or signal a process only when this task started it and
  ownership is proven: a child that is still held, or a member of a Job Object
  that this run created. A PID, start time, name, path, or parent is not proof.
  If ownership cannot be proven, refuse and report.
- Do not add a dangerous experiment that the task did not ask for. The
  detection rate of mutation tests is not a goal in itself.
- A copy of the source or a temporary directory isolates files, not side
  effects on the OS. Before running changed or mutated code, read every path
  that can end a process, including initialization and cleanup after a failure.
- In mutation tests, replace process termination with stand-ins by default.
- Never run a mutation that weakens a safeguard against a destructive effect
  (ending processes, deleting or overwriting files, changing permissions) in
  the user's environment, even with stand-ins. For processes, this includes
  target selection, identity, ownership, refusal, and cleanup. Test the decision
  as a pure function, or use a disposable environment that the user approved.
  When unsure, treat the mutation as one of these.
- If an accident is suspected, stop at once. Report it to the user and preserve
  the evidence first. Do not rerun, reproduce, or clean up.
- When a safety finding stays optional, record the assumptions that make this
  acceptable. Reassess it before changing any of them.

Background: [DBG3_C_PROCESS_SAFETY_DESIGN.md](docs/internal/debugger/DBG3_C_PROCESS_SAFETY_DESIGN.md)

## Tests and validation

Prefer tests that exercise production paths. Do not weaken assertions merely
to make tests pass. When a test fails on one platform, first distinguish a
production bug, a cross-platform inconsistency, a test portability bug, an
OS-specific semantic difference, and a concurrency or flakiness bug.

After relevant code changes, run the relevant tests first, then run the full
validation when practical.

```sh
cargo fmt --all -- --check
cargo check --locked --all-features
cargo clippy --locked --all-targets --all-features
cargo test --locked --all-features --no-fail-fast
git diff --check
```

Report what ran and what was skipped. Claim success only for checks that ran
and passed. Existing unrelated warnings are outside the task unless requested.

## Releases

[RELEASE.md](docs/internal/RELEASE.md) is the single source for the release
procedure, for every agent. Link to it instead of copying its steps into agent
instructions.

- Bump versions or prepare a release only when the user explicitly asks.
- The user performs release operations. Never create, move, or delete tags,
  push, or create or delete GitHub Releases on your own.

## References by task

| When you need to | Read |
| --- | --- |
| Locate a module, identify its responsibilities, or trace a data flow | The relevant part of [ARCHITECTURE.md](docs/internal/ARCHITECTURE.md) |
| Work on contracts such as file preservation, ownership checks, recovery, verdicts, authentication, submission, or concurrency | The relevant contracts in [INVARIANTS.md](docs/internal/INVARIANTS.md) |
| Prepare, verify, or troubleshoot a release, or change the CI and release workflows | [RELEASE.md](docs/internal/RELEASE.md) |
| Identify an internal document's purpose or status | The [internal index](docs/internal/README.md) |
| Change user-visible behavior | The relevant user-facing guides under `docs/*.md` and the [README](README.md) where relevant |

Read only the sections relevant to the task. Do not treat historical records
as current specifications. Use references to locate the implementation and
tests, and verify both before relying on a description of current behavior.

## When to update documentation

- Update ARCHITECTURE when module responsibilities or major processing flows
  change.
- Update INVARIANTS when behavioral contracts, rejection conditions, or the
  scope of guarantees change.
- Update the relevant user-facing documentation when operations or important
  user-visible behavior change.

Minor internal fixes that leave these areas unchanged do not require a
documentation update. If code and documentation disagree, investigate the
relevant implementation and tests before correcting the documentation.

The README and files under `docs/` are user-facing unless marked otherwise.
`docs/internal/` is developer-facing. Follow [docs/AGENTS.md](docs/AGENTS.md)
for the language, structure, and verification of user-facing documentation,
including the root README.
