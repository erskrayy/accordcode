# Agent core

The CLI agent loop is implemented in `crates/cli/src/agent.rs`. It owns the
shared message history, tool policy, cancellation, context compaction, usage
budget and model metrics. A scout subagent receives a fresh message list, a
read-only tool set, the parent access policy and the parent budget handle.

`crates/cli/src/tools.rs` is the enforcement boundary for native tools. Path
checks resolve existing paths, reject symlink components for writes, and apply
the same sandbox and network restrictions to foreground and background shell
commands. Tool output is bounded before it enters the model context; the
session log retains the full tool result where available.

## Council

`crates/council` persists a checkpoint after each participant result. Members
of one stage run concurrently, while synthesis waits for all earlier stages.
A failed member leaves the checkpoint resumable and does not discard completed
members. Cancellation and the stage deadline drop outstanding transport
requests. The persistence format is versioned and rejects incompatible
checkpoints.

## Background tasks

`crates/cli/src/background.rs` stores task state below `<storage>/tasks` with
mode `0700`, a lock, an `alive` lease and an append-only log. The state records
the currently executing prompt separately from queued prompts. A failed or
interrupted task therefore keeps the prompt that was in flight and all queued
prompts. `background::resume` returns a `ResumedTask` containing that prompt
and holds the worker lease until the value is dropped. A successful `next`
clears the current prompt and advances exactly one queued prompt. A worker
error is returned to the process supervisor after the state is marked `failed`.

`resume` is intentionally a core API in this branch. Command registration is
outside the permitted files and must be wired by the CLI command layer before
users can invoke it from `tasks`. The caller must retain the `ResumedTask`
while executing its prompt under the original access restrictions, then call
`next` only after that execution completes.

`tasks clean` removes only task directories whose state is `done`, `failed`,
`cancelled` or `interrupted`. Running and stopping tasks remain on disk so
their logs and queue state stay available.

PDF reads accept `page` and optional inclusive `end_page`. The range is limited
to 100 pages and extracted text to 1 MiB.
