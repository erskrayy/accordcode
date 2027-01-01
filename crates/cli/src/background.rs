use crate::{Cancellation, LaunchOptions, OutputFormat, terminal};
use nix::unistd::{dup2_stderr, dup2_stdout, setsid};
use std::{
    collections::VecDeque,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const TICK: Duration = Duration::from_millis(100);

pub fn exit(result: Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

pub fn spawn(args: &[OsString]) -> Result<()> {
    start(
        Command::new(std::env::current_exe()?)
            .arg("__bg_worker")
            .args(args),
    )
}

fn start(command: &mut Command) -> Result<()> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut id = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut id)?;
    if id.is_empty() {
        let output = child.wait_with_output()?;
        return Err(format!(
            "Cannot start task: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    print!("{id}");
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct State {
    status: String,
    #[serde(default)]
    current: Option<String>,
    #[serde(default)]
    queue: VecDeque<String>,
    #[serde(default)]
    launch: Option<TaskLaunch>,
    #[serde(default)]
    effects_started: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct TaskLaunch {
    cwd: PathBuf,
    fallback_model: Option<String>,
    #[serde(default)]
    auto: bool,
    plan: bool,
    tools: Option<Vec<String>>,
    access: crate::tools::ToolAccess,
    budget: Option<String>,
    session_name: Option<String>,
    output_format: String,
    json_schema: Option<String>,
}

impl TaskLaunch {
    fn from_options(options: &LaunchOptions) -> Result<Self> {
        Ok(Self {
            cwd: std::env::current_dir()?,
            fallback_model: options.fallback_model.clone(),
            auto: !options.write_mode,
            plan: options.plan,
            tools: options.tools.clone(),
            access: options.access.clone(),
            budget: options.budget.clone(),
            session_name: options.session_name.clone(),
            output_format: match options.output_format.unwrap_or(OutputFormat::StreamJson) {
                OutputFormat::Text => "text",
                OutputFormat::Json => "json",
                OutputFormat::StreamJson => "stream-json",
            }
            .into(),
            json_schema: options
                .json_schema
                .as_ref()
                .map(|schema| schema.source.clone()),
        })
    }

    fn options(&self, storage: &Path, prompt: String) -> Result<LaunchOptions> {
        let json_schema = self
            .json_schema
            .as_deref()
            .map(crate::ResponseSchema::parse)
            .transpose()?
            .map(std::sync::Arc::new);
        Ok(LaunchOptions {
            storage: Some(storage.to_path_buf()),
            cwd: Some(self.cwd.clone()),
            fallback_model: self.fallback_model.clone(),
            write_mode: !self.auto,
            plan: self.plan,
            tools: self.tools.clone(),
            access: self.access.clone(),
            budget: self.budget.clone(),
            session_name: self.session_name.clone(),
            prompt: Some(prompt),
            print: true,
            output_format: Some(match self.output_format.as_str() {
                "text" => OutputFormat::Text,
                "json" => OutputFormat::Json,
                "stream-json" => OutputFormat::StreamJson,
                _ => return Err("Invalid task output format".into()),
            }),
            json_schema,
            ..LaunchOptions::default()
        })
    }
}

fn open(path: PathBuf) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Invalid task file"));
    }
    Ok(file)
}

fn save(dir: &Path, state: &State) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, state)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join("state"))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

// Serialize queue admission with the worker's final empty-queue check.
fn update<T>(dir: &Path, change: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
    let guard = open(dir.join("lock"))?;
    guard.lock()?;
    let mut state = read_state(dir)?;
    let result = change(&mut state)?;
    save(dir, &state)?;
    Ok(result)
}

fn read_state(dir: &Path) -> Result<State> {
    let mut state: State = serde_json::from_reader(open(dir.join("state"))?)?;
    if matches!(state.status.as_str(), "running" | "stopping") {
        match open(dir.join("alive"))?.try_lock() {
            Ok(()) => state.status = "interrupted".into(),
            Err(fs::TryLockError::WouldBlock) => (),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    Ok(state)
}

fn root(storage: &Path) -> Result<PathBuf> {
    let root = storage.join("tasks");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)?;
    if !root.symlink_metadata()?.is_dir() {
        return Err("Invalid task directory".into());
    }
    Ok(root)
}

pub async fn work(opts: LaunchOptions) -> Result<()> {
    setsid()?;
    let storage = opts.storage.clone().ok_or("Missing storage")?;
    let dir = tempfile::Builder::new()
        .prefix("task-")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(root(&storage)?)?
        .keep();
    let alive = File::create_new(dir.join("alive"))?;
    alive.lock()?;
    File::create_new(dir.join("lock"))?;
    let log = OpenOptions::new()
        .create_new(true)
        .append(true)
        .mode(0o600)
        .open(dir.join("log"))?;
    save(
        &dir,
        &State {
            status: "running".into(),
            current: opts.prompt.clone(),
            queue: VecDeque::new(),
            effects_started: false,
            launch: Some(TaskLaunch::from_options(&opts)?),
        },
    )?;
    run_worker(&dir, &storage, opts, log).await
}

tokio::task_local! { static WORKER: PathBuf; }

// A retry starts a fresh model session. Once a tool could have changed the
// world, only advancing to a *different* queued prompt clears this barrier.
pub fn before_effect() -> accordcode_domain::Result<()> {
    WORKER
        .try_with(|dir| {
            update(dir, |state| {
                if state.status != "running" {
                    return Err("Task stopping".into());
                }
                state.effects_started = true;
                Ok(())
            })
            .map_err(|_| {
                accordcode_domain::AccordError::invalid(
                    "Cannot record task dispatch or task stopping",
                )
            })
        })
        .unwrap_or(Ok(()))
}

async fn run_worker(dir: &Path, storage: &Path, opts: LaunchOptions, log: File) -> Result<()> {
    println!("{}", dir.file_name().unwrap().to_string_lossy());
    io::stdout().flush()?;
    dup2_stdout(&log)?;
    dup2_stderr(&log)?;
    let cancel = Cancellation::default();
    let run = WORKER.scope(
        dir.to_owned(),
        terminal::run_with_cancel(storage, opts, cancel.clone(), Some(dir)),
    );
    tokio::pin!(run);
    let result = loop {
        tokio::select! {
            result = &mut run => break result,
            () = tokio::time::sleep(TICK) => {
                if read_state(dir)?.status == "stopping" { cancel.cancel(); }
            },
        }
    };
    if let Err(e) = &result {
        eprintln!("{e}");
        next(dir, true)?;
    }
    result.map_err(Into::into)
}

pub fn next(dir: &Path, failed: bool) -> Result<Option<String>> {
    update(dir, |state| {
        if state.status == "stopping" {
            state.status = "cancelled".into();
        } else if failed {
            state.status = "failed".into();
        } else {
            state.effects_started = false;
            state.current = None;
            if let Some(prompt) = state.queue.pop_front() {
                state.current = Some(prompt.clone());
                return Ok(Some(prompt));
            }
            state.status = "done".into();
        }
        Ok(None)
    })
}

/// A resumed task's prompt and the lease that keeps its state marked running.
pub struct ResumedTask {
    pub prompt: String,
    _alive: File,
}

/// Reopen a failed or interrupted task and hold its worker lease until dropped.
pub fn resume(dir: &Path) -> Result<Option<ResumedTask>> {
    let alive = open(dir.join("alive"))?;
    match alive.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => return Err("Task already has an active worker".into()),
        Err(fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    let prompt = update(dir, |state| {
        if !matches!(state.status.as_str(), "failed" | "interrupted" | "running") {
            return Err("Only failed or interrupted tasks can be resumed".into());
        }
        if state.effects_started {
            return Err("Tool effects may already exist. Inspect task logs and workspace before starting a new task. Automatic replay disabled.".into());
        }
        state.status = "running".into();
        if let Some(prompt) = &state.current {
            return Ok(Some(prompt.clone()));
        }
        if let Some(prompt) = state.queue.pop_front() {
            state.current = Some(prompt.clone());
            return Ok(Some(prompt));
        }
        Err("Task has no pending prompt to resume".into())
    })?;
    Ok(prompt.map(|prompt| ResumedTask {
        prompt,
        _alive: alive,
    }))
}

async fn resume_worker(dir: &Path, storage: &Path) -> Result<()> {
    setsid()?;
    let launch = read_state(dir)?
        .launch
        .ok_or("Task does not contain launch restrictions; it cannot be resumed safely")?;
    if !launch.cwd.is_absolute() || launch.cwd.canonicalize()? != launch.cwd {
        return Err("Task workspace has changed".into());
    }
    std::env::set_current_dir(&launch.cwd)?;
    let mut options = launch.options(storage, String::new())?;
    options.access.prepare()?;
    if options.access.extra_dirs != launch.access.extra_dirs {
        return Err("Task additional directories have changed".into());
    }
    let log = OpenOptions::new()
        .append(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(dir.join("log"))?;
    if !log.metadata()?.is_file() {
        return Err("Invalid task log".into());
    }
    let resumed = resume(dir)?.ok_or("Task has no pending prompt to resume")?;
    options.prompt = Some(resumed.prompt);
    run_worker(dir, storage, options, log).await
}

fn request(dir: &Path, text: Option<String>) -> Result<()> {
    update(dir, |s| {
        if s.status != "running" {
            return Err("Task is not running".into());
        }
        if let Some(text) = text {
            if text.trim().is_empty() || text.len() > 32768 || s.queue.len() >= 32 {
                return Err("Expected text up to 32 KiB and fewer than 32 queued messages".into());
            }
            s.queue.push_back(text);
        } else {
            s.status = "stopping".into();
        }
        Ok(())
    })
}

fn valid_id(id: &str) -> bool {
    id.starts_with("task-")
        && id.len() > 5
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn clean_tasks(root: &Path) -> Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() || !entry.file_name().to_str().is_some_and(valid_id) {
            continue;
        }
        let guard = match open(path.join("lock")) {
            Ok(guard) => guard,
            Err(_) => continue,
        };
        if guard.try_lock().is_err() {
            continue;
        }
        let state = match read_state(&path) {
            Ok(state) => state,
            Err(_) => continue,
        };
        if matches!(
            state.status.as_str(),
            "done" | "failed" | "cancelled" | "interrupted"
        ) {
            let Ok(alive) = open(path.join("alive")) else {
                continue;
            };
            if alive.try_lock().is_err() {
                continue;
            }
            fs::remove_dir_all(path)?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[test]
fn task_queue_and_worker_lifetime() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let alive = File::create_new(dir.join("alive"))?;
    alive.lock()?;
    File::create_new(dir.join("lock"))?;
    let start = || {
        save(
            dir,
            &State {
                status: "running".into(),
                current: None,
                queue: VecDeque::new(),
                launch: None,
                effects_started: false,
            },
        )
    };
    start()?;
    request(dir, Some("one".into()))?;
    request(dir, Some("two".into()))?;
    assert_eq!(next(dir, false)?.as_deref(), Some("one"));
    assert_eq!(next(dir, false)?.as_deref(), Some("two"));
    assert!(next(dir, false)?.is_none());
    assert_eq!(read_state(dir)?.status, "done");
    assert!(request(dir, Some("late".into())).is_err());
    start()?;
    request(dir, Some("discard".into()))?;
    request(dir, None)?;
    assert!(next(dir, true)?.is_none());
    assert_eq!(read_state(dir)?.status, "cancelled");
    start()?;
    alive.unlock()?;
    assert_eq!(read_state(dir)?.status, "interrupted");
    assert!(request(dir, None).is_err());
    Ok(())
}

#[test]
fn failed_task_keeps_current_and_queued_prompts_for_resume() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let alive = File::create_new(dir.join("alive"))?;
    alive.lock()?;
    File::create_new(dir.join("lock"))?;
    save(
        dir,
        &State {
            status: "running".into(),
            current: None,
            queue: VecDeque::new(),
            launch: None,
            effects_started: false,
        },
    )?;

    request(dir, Some("first".into()))?;
    request(dir, Some("second".into()))?;
    assert_eq!(next(dir, false)?.as_deref(), Some("first"));
    assert!(next(dir, true)?.is_none());
    alive.unlock()?;
    assert_eq!(read_state(dir)?.status, "failed");
    let resumed = resume(dir)?.unwrap();
    assert_eq!(resumed.prompt, "first");
    assert_eq!(read_state(dir)?.status, "running");
    assert_eq!(next(dir, false)?.as_deref(), Some("second"));
    assert!(next(dir, false)?.is_none());
    assert_eq!(read_state(dir)?.status, "done");
    Ok(())
}

#[test]
fn crash_after_dispatch_cannot_replay_or_consume_queue() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let alive = File::create_new(dir.join("alive"))?;
    alive.lock()?;
    File::create_new(dir.join("lock"))?;
    save(
        dir,
        &State {
            status: "running".into(),
            current: Some("effect".into()),
            queue: ["later".into()].into(),
            launch: None,
            effects_started: false,
        },
    )?;
    WORKER.sync_scope(dir.to_owned(), before_effect).unwrap();
    drop(alive);
    assert!(resume(dir).is_err());
    let saved = read_state(dir)?;
    assert_eq!(saved.status, "interrupted");
    assert_eq!(saved.queue, ["later"]);
    Ok(())
}

#[test]
fn interrupted_task_can_be_reopened_once() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let alive = File::create_new(dir.join("alive"))?;
    alive.lock()?;
    File::create_new(dir.join("lock"))?;
    save(
        dir,
        &State {
            status: "running".into(),
            current: Some("retry me".into()),
            queue: VecDeque::new(),
            launch: None,
            effects_started: false,
        },
    )?;
    alive.unlock()?;
    let resumed = resume(dir)?.unwrap();
    assert_eq!(resumed.prompt, "retry me");
    assert!(resume(dir).is_err());
    assert_eq!(read_state(dir)?.status, "running");
    assert!(next(dir, false)?.is_none());
    drop(resumed);
    assert_eq!(read_state(dir)?.status, "done");
    assert!(resume(dir).is_err());
    Ok(())
}

#[test]
fn clean_tasks_removes_terminal_tasks_and_keeps_running_tasks() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let mut leases = Vec::new();
    for (name, status) in [
        ("done", "done"),
        ("failed", "failed"),
        ("running", "running"),
        ("finishing", "done"),
        ("foreign", "done"),
    ] {
        let dir = if name == "foreign" {
            root.join(name)
        } else {
            root.join(format!("task-{name}"))
        };
        fs::create_dir(&dir)?;
        let alive = File::create(dir.join("alive"))?;
        if status == "running" || name == "finishing" {
            alive.lock()?;
            leases.push(alive);
        }
        File::create(dir.join("lock"))?;
        save(
            &dir,
            &State {
                status: status.into(),
                current: None,
                queue: VecDeque::new(),
                launch: None,
                effects_started: false,
            },
        )?;
    }
    assert_eq!(clean_tasks(root)?, 2);
    assert!(!root.join("task-done").exists());
    assert!(!root.join("task-failed").exists());
    assert!(root.join("task-running").exists());
    Ok(())
}

pub async fn manage(args: &[OsString]) -> Result<()> {
    let (args, storage) = match args {
        [rest @ .., flag, path] if flag == "--storage" => (rest, Some(PathBuf::from(path))),
        _ => (args, None),
    };
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        println!("Usage: accordcode tasks [COMMAND] [--storage DIR]
  list           List tasks and queue lengths (default)
  logs ID        Print the task log
  attach ID      Follow the log; Ctrl+C requests cancellation
  queue ID TEXT  Add a message to a running task
  stop ID        Request cancellation
  resume ID      Retry a failed or interrupted task in a fresh session; blocked after possible tool effects
  clean          Permanently delete all completed, failed, interrupted and cancelled tasks, including logs and pending prompts");
        return Ok(());
    }
    let storage = match storage {
        Some(path) => path,
        None => terminal::default_storage()?,
    };
    let root = root(&storage)?;
    let args = args
        .iter()
        .map(|a| a.to_str().ok_or("Invalid task argument"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if matches!(args.as_slice(), [] | ["list"]) {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && let Ok(state) = read_state(&entry.path())
            {
                println!(
                    "{}\t{}\tqueued={}",
                    terminal::clean_text(&entry.file_name().to_string_lossy()),
                    state.status,
                    state.queue.len()
                );
            }
        }
        return Ok(());
    }
    if args.as_slice() == ["clean"] {
        println!("Removed {} completed tasks", clean_tasks(&root)?);
        return Ok(());
    }
    let [op, id, rest @ ..] = args.as_slice() else {
        return Err(
            "Expected tasks list|clean|resume ID|logs ID|attach ID|queue ID TEXT|stop ID".into(),
        );
    };
    if !valid_id(id) {
        return Err("Invalid task ID".into());
    }
    let dir = root.join(id);
    if !dir.symlink_metadata()?.is_dir() {
        return Err("Invalid task directory".into());
    }
    match (*op, rest) {
        ("resume", []) => start(
            Command::new(std::env::current_exe()?)
                .args(["tasks", "__resume", id, "--storage"])
                .arg(storage.canonicalize()?),
        ),
        ("__resume", []) => resume_worker(&dir.canonicalize()?, &storage.canonicalize()?).await,
        ("stop", []) => request(&dir, None),
        ("queue", _) => request(&dir, Some(rest.join(" "))),
        ("logs" | "attach", []) => {
            let mut log = BufReader::new(open(dir.join("log"))?);
            loop {
                let status = read_state(&dir)?.status;
                let mut line = Vec::new();
                while log.read_until(b'\n', &mut line)? != 0 {
                    print!("{}", terminal::clean_text(&String::from_utf8_lossy(&line)));
                    line.clear();
                }
                io::stdout().flush()?;
                if *op == "logs" || status == "done" {
                    return Ok(());
                }
                if !matches!(status.as_str(), "running" | "stopping") {
                    return Err(status.into());
                }
                tokio::select! {
                    ()=tokio::time::sleep(TICK)=>(),
                    result=tokio::signal::ctrl_c()=>{result?;return request(&dir,None);}
                }
            }
        }
        _ => Err("Invalid task arguments".into()),
    }
}
