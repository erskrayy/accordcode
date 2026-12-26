use crate::{Cancellation, LaunchOptions, terminal};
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
    let mut child = Command::new(std::env::current_exe()?)
        .arg("__bg_worker")
        .args(args)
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
    tmp.persist(dir.join("state"))?;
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
            current: None,
            queue: VecDeque::new(),
        },
    )?;
    println!("{}", dir.file_name().unwrap().to_string_lossy());
    io::stdout().flush()?;
    dup2_stdout(&log)?;
    dup2_stderr(&log)?;
    let cancel = Cancellation::default();
    let run = terminal::run_with_cancel(&storage, opts, cancel.clone(), Some(&dir));
    tokio::pin!(run);
    let result = loop {
        tokio::select! {
            result = &mut run => break result,
            () = tokio::time::sleep(TICK) => {
                if read_state(&dir)?.status == "stopping" { cancel.cancel(); }
            },
        }
    };
    if let Err(e) = &result {
        eprintln!("{e}");
        next(&dir, true)?;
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
    #[allow(dead_code)] // Read by the command-layer integration point.
    pub prompt: String,
    _alive: File,
}

/// Reopen a failed or interrupted task and hold its worker lease until dropped.
#[allow(dead_code)]
pub fn resume(dir: &Path) -> Result<Option<ResumedTask>> {
    let alive = open(dir.join("alive"))?;
    match alive.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => return Err("Task already has an active worker".into()),
        Err(fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    let prompt = update(dir, |state| {
        if !matches!(
            state.status.as_str(),
            "failed" | "interrupted" | "running" | "stopping"
        ) {
            return Err("Only failed or interrupted tasks can be resumed".into());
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

fn clean_tasks(root: &Path) -> Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let guard = match open(path.join("lock")) {
            Ok(guard) => guard,
            Err(_) => continue,
        };
        if guard.lock().is_err() {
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
    drop(alive);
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
        },
    )?;

    request(dir, Some("first".into()))?;
    request(dir, Some("second".into()))?;
    assert_eq!(next(dir, false)?.as_deref(), Some("first"));
    assert!(next(dir, true)?.is_none());
    drop(alive);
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
        },
    )?;
    drop(alive);
    let resumed = resume(dir)?.unwrap();
    assert_eq!(resumed.prompt, "retry me");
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
    ] {
        let dir = root.join(format!("task-{name}"));
        fs::create_dir(&dir)?;
        let alive = File::create(dir.join("alive"))?;
        if status == "running" {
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
        [args @ .., flag, path] if flag == "--storage" => (args, PathBuf::from(path)),
        _ => (args, terminal::default_storage()?),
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
        return Err("Expected tasks list|logs ID|attach ID|queue ID TEXT|stop ID".into());
    };
    if !id.starts_with("task-") || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err("Invalid task ID".into());
    }
    let dir = root.join(id);
    if !dir.symlink_metadata()?.is_dir() {
        return Err("Invalid task directory".into());
    }
    match (*op, rest) {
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
