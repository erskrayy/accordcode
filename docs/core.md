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

Automatic LSP diagnostics check the destination of a move and the changed
files of a successful patch in order. All paths share a five-second deadline
and an eight-message limit. Deny rules are checked separately for each path.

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

`accordcode tasks resume ID [--storage DIR]` starts a detached worker and prints
the same ID. It retries the in-flight prompt, then processes queued messages.
It reuses the original workspace, sandbox, additional directories, network
policy, tool filter, plan mode, fallback, output format and JSON schema.
Older tasks without launch settings cannot be retried. Each retry starts a fresh
session with the configured budget and the currently selected connection/model.
Review the log and workspace before retrying: prior tool effects can repeat.

`tasks clean` permanently deletes logs and pending prompts for `done`, `failed`,
`cancelled` or `interrupted`. Running and stopping tasks remain on disk so
their logs and queue state stay available.

## PDF reads

PDF reads accept `page` and optional inclusive `end_page`. The range is limited
to 100 pages and extracted text to 1 MiB.

## Offline CLI acceptance test

Run `cargo test -p accordcode --locked --offline --test core_loopback -- --ignored`
on Linux with bubblewrap, Python 3, `timeout` and the `/usr/bin/secret-tool` mount point.
The test runs the compiled CLI with temporary storage, a dummy secret helper
inside bubblewrap and an HTTP server bound to `127.0.0.1`. It checks a retry
after missing connection setup, a nested scout, a queued follow-up, Council
editing and reviewing a local file, a read-only planning run, stopping a retry,
reading a notebook from an additional directory and multi-file LSP diagnostics.
It also forces automatic context compaction and verifies that a new CLI process
receives the summary, recent answers and the current prompt on session resume.
