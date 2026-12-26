# Core integration points

`main.rs` already forwards `tasks` to `background::manage`. Both `tasks resume ID`
and `tasks clean` are registered there. Add these two entries to the top-level
usage text and shell completions when integrating the CLI changes. Keep the
internal `__resume` worker out of public help.

Update the README's LSP section during integration: a patch now checks changed
files in order, sharing five seconds and eight messages across the batch.

See [core.md](core.md) for retry semantics, including the fresh session and
budget, and for the destructive effect of cleanup on retryable tasks.
