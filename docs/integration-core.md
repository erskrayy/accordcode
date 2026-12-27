# Core integration points

`main.rs` already forwards `tasks` to `background::manage`. Both `tasks resume ID`
and `tasks clean` are registered there and listed in `tasks --help`, the README
and shell completions. The remaining change in `main.rs` is the top-level usage line:

```text
  accordcode tasks [list|logs ID|attach ID|queue ID TEXT|stop ID|resume ID|clean|--help] [--storage DIR]
```

Keep the internal `__resume` worker out of public help.

See [core.md](core.md) for retry semantics, including the fresh session and
budget, and for the destructive effect of cleanup on retryable tasks.
