# Core integration points

`main.rs` forwards `tasks` to `background::manage`. Both `tasks resume ID`
and `tasks clean` are listed in `--help`, `tasks --help`, the README and shell
completions. The internal `__resume` worker stays out of public help.

See [core.md](core.md) for retry semantics, including the fresh session and
budget, and for the destructive effect of cleanup on retryable tasks.
