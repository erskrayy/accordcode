# Core integration points

The core branch adds `background::resume(dir: &Path) -> Result<Option<String>>`.
Register a `tasks resume <task-id>` command in the command dispatch layer when
integrating this branch. The handler should:

1. Resolve and validate the task directory using the existing task storage
   rules.
2. Call `background::resume` and launch a worker with the original
   `LaunchOptions`, including sandbox, `--add-dir`, `--no-network`, tool
   filters and permission mode.
3. Feed the returned prompt to the worker. On successful completion call
   `background::next(dir, false)`; on failure call `background::next(dir, true)`.
4. Preserve the existing task log and process-tree cancellation behavior.

Do not resume a task by constructing a new unrestricted `LaunchOptions`.
Registration belongs in `crates/cli/src/main.rs` or `commands.rs`, which this
branch deliberately leaves unchanged.
