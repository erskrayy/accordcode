//! Local desktop Git inspection. Every Git command points at an isolated,
//! disposable metadata snapshot, never the project's executable Git config.
//! Only fixed read-only commands run; no staging, commit, fetch or push.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{ErrorKind, Read},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
    },
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncReadExt;

const LIST_LIMIT: usize = 4 * 1024 * 1024;
const DIFF_LIMIT: usize = 8 * 1024 * 1024;
const INDEX_LIMIT: usize = 64 * 1024 * 1024;
const UNTRACKED_BUDGET: usize = 16 * 1024 * 1024;
const MAX_FILES: usize = 3000;
const TIME_LIMIT: Duration = Duration::from_secs(4);
const BASE_REF: &str = "refs/remotes/origin/main";
const BASE_LABEL: &str = "origin/main";
const BASE_RANGE: &str = "refs/remotes/origin/main...HEAD";
const BAD_METADATA: &str = "Git metadata is unsupported or unsafe. Open a normal repository root.";

type GResult<T> = Result<T, String>;
fn fail(message: &str) -> String {
    message.to_owned()
}

fn isolated_git(cwd: &Path) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("/usr/bin/git");
    cmd.current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C.UTF-8")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd
}
struct CommandOutput {
    bytes: Vec<u8>,
    truncated: bool,
    code: i32,
}
async fn output(mut command: tokio::process::Command, limit: usize) -> GResult<CommandOutput> {
    let mut child = command
        .spawn()
        .map_err(|_| fail("Git executable is unavailable."))?;
    let out = child
        .stdout
        .take()
        .ok_or_else(|| fail("Git output is unavailable."))?;
    let result = tokio::time::timeout(TIME_LIMIT, async {
        let mut bytes = Vec::new();
        out.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| fail("Could not read Git output."))?;
        let truncated = bytes.len() > limit;
        if truncated {
            bytes.truncate(limit);
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Ok(CommandOutput {
                bytes,
                truncated,
                code: 0,
            });
        }
        let status = child
            .wait()
            .await
            .map_err(|_| fail("Git process failed."))?;
        Ok(CommandOutput {
            bytes,
            truncated,
            code: status.code().unwrap_or(-1),
        })
    })
    .await;
    match result {
        Ok(value) => value,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            Err(fail(
                "Git inspection timed out; use a smaller workspace or try again.",
            ))
        }
    }
}

fn read_local(path: &Path, limit: usize, optional: bool) -> GResult<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if optional && e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(fail(BAD_METADATA)),
    };
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.len() > limit as u64
        || path.canonicalize().ok().as_deref() != Some(path)
    {
        return Err(fail(BAD_METADATA));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| fail(BAD_METADATA))?;
    let current = file.metadata().map_err(|_| fail(BAD_METADATA))?;
    if !current.is_file()
        || current.nlink() != 1
        || current.len() > limit as u64
        || fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
            .ok()
            .as_deref()
            != Some(path)
    {
        return Err(fail(BAD_METADATA));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| fail(BAD_METADATA))?;
    if bytes.len() > limit {
        return Err(fail(BAD_METADATA));
    }
    Ok(Some(bytes))
}
fn absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind()==ErrorKind::NotFound)
}
fn dir_is_local(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
        && path.canonicalize().ok().as_deref() == Some(path)
}
fn write_copy(source: &Path, dest: &Path, limit: usize, optional: bool) -> GResult<()> {
    if let Some(bytes) = read_local(source, limit, optional)? {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|_| fail(BAD_METADATA))?;
        }
        fs::write(dest, bytes).map_err(|_| fail(BAD_METADATA))?;
    }
    Ok(())
}
fn bool_value(value: &str) -> Option<&'static str> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" | "" => Some("true"),
        "false" | "no" | "off" | "0" => Some("false"),
        _ => None,
    }
}
fn valid_ref(reference: &str) -> bool {
    reference.starts_with("refs/heads/")
        && reference.len() < 1024
        && !reference.ends_with('/')
        && !reference.contains("//")
        && !reference
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ' ' | '~' | '^' | ':' | '?' | '*' | '['))
        && Path::new(reference)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        && !reference
            .split('/')
            .any(|p| p.starts_with('.') || p.ends_with(".lock") || p.contains(".."))
}
fn hex_id(id: &str, len: usize) -> bool {
    id.len() == len && id.bytes().all(|b| b.is_ascii_hexdigit())
}

struct Snapshot {
    root: PathBuf,
    objects: PathBuf,
    _temp: tempfile::TempDir,
    metadata: PathBuf,
    branch: String,
    base_available: bool,
}
impl Snapshot {
    /// Return None for a plain workspace without Git, never traverse to parent repo.
    async fn create(root: &Path) -> GResult<Option<Self>> {
        let root = root.canonicalize().map_err(|_| fail(BAD_METADATA))?;
        if !crate::tools::safe_workspace(&root) {
            return Err(fail(BAD_METADATA));
        }
        let original = root.join(".git");
        if absent(&original) {
            return Ok(None);
        }
        let objects = original.join("objects");
        if !dir_is_local(&original)
            || !dir_is_local(&objects)
            || !absent(&objects.join("info")) && !dir_is_local(&objects.join("info"))
            || !absent(&objects.join("pack")) && !dir_is_local(&objects.join("pack"))
            || !absent(&objects.join("info/alternates"))
            || !absent(&objects.join("info/http-alternates"))
            || !absent(&original.join("commondir"))
            || !absent(&original.join("config.worktree"))
        {
            return Err(fail(BAD_METADATA));
        }

        // Copy metadata to a private directory. Git cannot read original config
        // through -C, includes, filters, hooks, pager, worktree or globals.
        let temp = tempfile::Builder::new()
            .prefix("accord-git-view-")
            .tempdir()
            .map_err(|_| fail("Could not open private Git snapshot."))?;
        let meta = temp.path().join("repo");
        fs::create_dir_all(meta.join("refs/heads"))
            .and_then(|_| fs::create_dir_all(meta.join("objects")))
            .map_err(|_| fail(BAD_METADATA))?;
        let original_conf = temp.path().join("source-config");
        write_copy(&original.join("config"), &original_conf, 256 * 1024, false)?;
        let mut command = isolated_git(temp.path());
        command
            .arg("config")
            .arg("--file")
            .arg(&original_conf)
            .args([
                "--no-includes",
                "--null",
                "--get-regexp",
                r"^(core\.|extensions\.|filter\.|include\.|includeif\.)",
            ]);
        let parsed = output(command, 256 * 1024).await?;
        if parsed.truncated || !matches!(parsed.code, 0 | 1) {
            return Err(fail(BAD_METADATA));
        }
        let mut core = String::from("bare = false\nfilemode = true\n");
        let mut format = "0";
        let mut object_format = "sha1";
        let config = std::str::from_utf8(&parsed.bytes).map_err(|_| fail(BAD_METADATA))?;
        for entry in config.split('\0').filter(|v| !v.is_empty()) {
            let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
            if key.starts_with("filter.")
                || key.starts_with("include.")
                || key.starts_with("includeif.")
            {
                // Refuse rather than misrepresent Git LFS or custom clean filters.
                return Err(fail(
                    "Git filters/includes are configured. Read-only inspection is disabled for this repository.",
                ));
            }
            if key == "core.worktree"
                || matches!(
                    key,
                    "core.sparsecheckout" | "core.sparsecheckoutcone" | "core.bare"
                ) && bool_value(value) == Some("true")
            {
                return Err(fail(BAD_METADATA));
            }
            match key {
                "core.repositoryformatversion" => {
                    format = match value {
                        "0" => "0",
                        "1" => "1",
                        _ => return Err(fail(BAD_METADATA)),
                    };
                }
                "extensions.objectformat" => {
                    object_format = match value {
                        "sha1" => "sha1",
                        "sha256" => "sha256",
                        _ => return Err(fail(BAD_METADATA)),
                    };
                }
                k if k.starts_with("extensions.") => return Err(fail(BAD_METADATA)),
                "core.filemode" | "core.ignorecase" | "core.symlinks" => {
                    let v = bool_value(value).ok_or_else(|| fail(BAD_METADATA))?;
                    core.push_str(&format!("{} = {v}\n", &key[5..]));
                }
                "core.autocrlf" => {
                    let v = if value.eq_ignore_ascii_case("input") {
                        "input"
                    } else {
                        bool_value(value).ok_or_else(|| fail(BAD_METADATA))?
                    };
                    core.push_str(&format!("autocrlf = {v}\n"));
                }
                "core.eol" => {
                    let v = match value {
                        "lf" | "crlf" | "native" => value,
                        _ => return Err(fail(BAD_METADATA)),
                    };
                    core.push_str(&format!("eol = {v}\n"));
                }
                _ => {}
            }
        }
        let mut safe_config = format!("[core]\nrepositoryformatversion = {format}\n{core}");
        if object_format == "sha256" {
            if format != "1" {
                return Err(fail(BAD_METADATA));
            }
            safe_config.push_str("[extensions]\nobjectformat = sha256\n");
        }
        fs::write(meta.join("config"), safe_config).map_err(|_| fail(BAD_METADATA))?;
        let head =
            read_local(&original.join("HEAD"), 4096, false)?.ok_or_else(|| fail(BAD_METADATA))?;
        let head_text = std::str::from_utf8(&head)
            .map_err(|_| fail(BAD_METADATA))?
            .trim_end_matches(['\n', '\r']);
        let id_len = if object_format == "sha256" { 64 } else { 40 };
        let branch = if let Some(reference) = head_text.strip_prefix("ref: ") {
            if !valid_ref(reference) {
                return Err(fail(BAD_METADATA));
            }
            if let Some(data) = read_local(&original.join(reference), 4096, true)? {
                let oid = std::str::from_utf8(&data)
                    .map_err(|_| fail(BAD_METADATA))?
                    .trim_end_matches(['\n', '\r']);
                if !hex_id(oid, id_len) {
                    return Err(fail(BAD_METADATA));
                }
                let path = meta.join(reference);
                fs::create_dir_all(path.parent().ok_or_else(|| fail(BAD_METADATA))?)
                    .map_err(|_| fail(BAD_METADATA))?;
                fs::write(path, data).map_err(|_| fail(BAD_METADATA))?;
            }
            reference
                .strip_prefix("refs/heads/")
                .unwrap_or(reference)
                .to_owned()
        } else {
            if !hex_id(head_text, id_len) {
                return Err(fail(BAD_METADATA));
            }
            format!("detached {}", &head_text[..12])
        };
        fs::write(meta.join("HEAD"), head).map_err(|_| fail(BAD_METADATA))?;
        // Never point at the original index. Even an unexpected lock/refresh can
        // affect only the temporary snapshot and cannot write project state.
        let source_index = original.join("index");
        let target_index = meta.join("index");
        let before = fs::symlink_metadata(&source_index)
            .ok()
            .and_then(|m| m.modified().ok());
        write_copy(&source_index, &target_index, INDEX_LIMIT, true)?;
        if let Some(modified) = before {
            // Git detects "racily clean" entries relative to the index file's
            // original mtime. Resetting that time when copying the index can
            // hide an immediate same-size edit; preserve it exactly.
            let after = fs::symlink_metadata(&source_index)
                .ok()
                .and_then(|m| m.modified().ok());
            if after != Some(modified) {
                return Err(fail(
                    "Git index changed while taking a snapshot. Refresh Git status.",
                ));
            }
            fs::File::open(&target_index)
                .and_then(|f| f.set_times(fs::FileTimes::new().set_modified(modified)))
                .map_err(|_| fail(BAD_METADATA))?;
        }
        write_copy(
            &original.join("packed-refs"),
            &meta.join("packed-refs"),
            16 * 1024 * 1024,
            true,
        )?;
        let mut base_available = false;
        if let Some(data) = read_local(&original.join(BASE_REF), 4096, true)? {
            let oid = std::str::from_utf8(&data)
                .map_err(|_| fail(BAD_METADATA))?
                .trim_end_matches(['\n', '\r']);
            if !hex_id(oid, id_len) {
                return Err(fail(BAD_METADATA));
            }
            let path = meta.join(BASE_REF);
            fs::create_dir_all(path.parent().ok_or_else(|| fail(BAD_METADATA))?)
                .map_err(|_| fail(BAD_METADATA))?;
            fs::write(path, data).map_err(|_| fail(BAD_METADATA))?;
            base_available = true;
        } else if let Ok(packed) = fs::read_to_string(meta.join("packed-refs")) {
            base_available = packed.lines().any(|line| {
                line.split_once(' ')
                    .is_some_and(|(oid, name)| name == BASE_REF && hex_id(oid, id_len))
            });
        }
        write_copy(
            &original.join("shallow"),
            &meta.join("shallow"),
            4 * 1024 * 1024,
            true,
        )?;
        write_copy(
            &original.join("info/exclude"),
            &meta.join("info/exclude"),
            256 * 1024,
            true,
        )?;
        write_copy(
            &original.join("info/attributes"),
            &meta.join("info/attributes"),
            256 * 1024,
            true,
        )?;
        // A split index refers to a local sharedindex.*. Copy bounded data only.
        let mut shared_total = 0usize;
        for entry in fs::read_dir(&original).map_err(|_| fail(BAD_METADATA))? {
            let entry = entry.map_err(|_| fail(BAD_METADATA))?;
            let name = entry.file_name();
            if let Some(name) = name
                .to_str()
                .filter(|s| s.starts_with("sharedindex.") && hex_id(&s[12..], id_len))
                && let Some(bytes) = read_local(
                    &entry.path(),
                    INDEX_LIMIT.saturating_sub(shared_total),
                    false,
                )?
            {
                shared_total += bytes.len();
                fs::write(meta.join(name), bytes).map_err(|_| fail(BAD_METADATA))?;
            }
        }
        Ok(Some(Self {
            root,
            objects,
            _temp: temp,
            metadata: meta,
            branch,
            base_available,
        }))
    }
    fn command(&self, args: &[&str]) -> tokio::process::Command {
        self.command_for(&self.root, args)
    }
    fn command_for(&self, worktree: &Path, args: &[&str]) -> tokio::process::Command {
        let mut command = isolated_git(worktree);
        command
            .env("GIT_OBJECT_DIRECTORY", &self.objects)
            .arg("--git-dir")
            .arg(&self.metadata)
            .arg("--work-tree")
            .arg(worktree)
            .args([
                "--no-pager",
                "--no-optional-locks",
                "--literal-pathspecs",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.untrackedCache=false",
                "-c",
                "core.attributesFile=/dev/null",
                "-c",
                "core.excludesFile=/dev/null",
                "-c",
                "core.bigFileThreshold=16m",
                "-c",
                "color.ui=false",
                "-c",
                "diff.external=",
                "-c",
                "protocol.allow=never",
                "-c",
                "submodule.recurse=false",
                "-c",
                "gc.auto=0",
                "-c",
                "maintenance.auto=false",
            ])
            .args(args);
        command
    }
    async fn complete(&self, args: &[&str], limit: usize) -> GResult<Vec<u8>> {
        let result = output(self.command(args), limit).await?;
        if result.truncated {
            return Err(fail("Git result exceeded the safe inspection limit."));
        }
        if result.code != 0 {
            return Err(fail("Git could not inspect this repository."));
        }
        Ok(result.bytes)
    }
    async fn changes(&self) -> GResult<Changes> {
        parse_status(
            &self
                .complete(
                    &[
                        "status",
                        "--porcelain=v1",
                        "-z",
                        "--untracked-files=all",
                        "--find-renames=50%",
                        "--ignore-submodules=all",
                    ],
                    LIST_LIMIT,
                )
                .await?,
        )
    }
    async fn compare_changes(&self) -> GResult<Changes> {
        if !self.base_available {
            return Err(fail(
                "Local origin/main is unavailable. No network request was made.",
            ));
        }
        parse_name_status(
            &self
                .complete(
                    &[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--no-color",
                        "--find-renames=50%",
                        "--ignore-submodules=all",
                        "--name-status",
                        "-z",
                        BASE_RANGE,
                        "--",
                    ],
                    LIST_LIMIT,
                )
                .await?,
        )
    }
    async fn compare_numstat(&self) -> GResult<HashMap<String, Counts>> {
        parse_numstat(
            &self
                .complete(
                    &[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--no-color",
                        "--find-renames=50%",
                        "--ignore-submodules=all",
                        "--numstat",
                        "-z",
                        BASE_RANGE,
                        "--",
                    ],
                    LIST_LIMIT,
                )
                .await?,
        )
    }
    async fn numstat(&self, staged: bool) -> GResult<HashMap<String, Counts>> {
        let mut args = vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--find-renames=50%",
            "--ignore-submodules=all",
            "--numstat",
            "-z",
        ];
        if staged {
            args.push("--cached")
        }
        args.push("--");
        parse_numstat(&self.complete(&args, LIST_LIMIT).await?)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Default, PartialEq, Eq)]
struct Counts {
    additions: Option<u64>,
    deletions: Option<u64>,
    binary: bool,
}
impl Counts {
    fn zero() -> Self {
        Self {
            additions: Some(0),
            deletions: Some(0),
            binary: false,
        }
    }
    fn binary() -> Self {
        Self {
            additions: Some(0),
            deletions: Some(0),
            binary: true,
        }
    }
    fn from_num(a: &[u8], d: &[u8]) -> GResult<Self> {
        if a == b"-" && d == b"-" {
            return Ok(Self::binary());
        }
        let parse = |value: &[u8]| {
            std::str::from_utf8(value)
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
        };
        Ok(Self {
            additions: Some(parse(a).ok_or_else(|| fail("Invalid Git statistics."))?),
            deletions: Some(parse(d).ok_or_else(|| fail("Invalid Git statistics."))?),
            binary: false,
        })
    }
}
#[derive(Clone, Debug, Serialize)]
struct Changed {
    path: String,
    old_path: Option<String>,
    index: char,
    worktree: char,
    untracked: bool,
    base: bool,
    staged: Counts,
    working: Counts,
    additions: Option<u64>,
    deletions: Option<u64>,
    binary: bool,
    diff_available: bool,
}
impl Changed {
    fn staged_changed(&self) -> bool {
        !self.untracked && self.index != ' '
    }
    fn working_changed(&self) -> bool {
        self.untracked || self.worktree != ' '
    }
}
struct Changes {
    files: Vec<Changed>,
    total: usize,
    unsupported: usize,
}
fn parse_status(bytes: &[u8]) -> GResult<Changes> {
    let mut parts = bytes.split(|&v| v == 0).peekable();
    let mut files = Vec::new();
    let mut total = 0;
    let mut unsupported = 0;
    while let Some(record) = parts.next() {
        if record.is_empty() {
            if parts.peek().is_some() {
                return Err(fail("Invalid Git status."));
            }
            break;
        }
        if record.len() < 4 || record[2] != b' ' {
            return Err(fail("Invalid Git status."));
        }
        let index = record[0] as char;
        let worktree = record[1] as char;
        if !matches!(index, ' ' | 'M' | 'T' | 'A' | 'D' | 'R' | 'C' | 'U' | '?')
            || !matches!(
                worktree,
                ' ' | 'M' | 'T' | 'A' | 'D' | 'R' | 'C' | 'U' | '?'
            )
        {
            return Err(fail("Invalid Git status."));
        }
        let old = if matches!(index, 'R' | 'C') || matches!(worktree, 'R' | 'C') {
            Some(parts.next().ok_or_else(|| fail("Incomplete Git rename."))?)
        } else {
            None
        };
        total += 1;
        let Ok(path) = std::str::from_utf8(&record[3..]) else {
            unsupported += 1;
            continue;
        };
        let old_path = match old {
            Some(value) => match std::str::from_utf8(value) {
                Ok(v) => Some(v.to_owned()),
                Err(_) => {
                    unsupported += 1;
                    continue;
                }
            },
            None => None,
        };
        if files.len() >= MAX_FILES {
            continue;
        }
        files.push(Changed {
            path: path.to_owned(),
            old_path,
            index,
            worktree,
            untracked: index == '?' && worktree == '?',
            base: false,
            staged: Counts::zero(),
            working: Counts::zero(),
            additions: Some(0),
            deletions: Some(0),
            binary: false,
            diff_available: false,
        });
    }
    Ok(Changes {
        files,
        total,
        unsupported,
    })
}
fn parse_name_status(bytes: &[u8]) -> GResult<Changes> {
    let mut parts = bytes.split(|&v| v == 0).peekable();
    let mut files = Vec::new();
    let mut total = 0;
    let mut unsupported = 0;
    while let Some(record) = parts.next() {
        if record.is_empty() {
            if parts.peek().is_some() {
                return Err(fail("Invalid comparison status."));
            }
            break;
        }
        let code = record[0] as char;
        if !matches!(code, 'A' | 'D' | 'M' | 'R' | 'C' | 'T' | 'U') {
            return Err(fail("Invalid comparison status."));
        }
        let first = parts
            .next()
            .ok_or_else(|| fail("Incomplete comparison file."))?;
        let (old, path) = if matches!(code, 'R' | 'C') {
            (
                Some(first),
                parts
                    .next()
                    .ok_or_else(|| fail("Incomplete comparison rename."))?,
            )
        } else {
            (None, first)
        };
        total += 1;
        let Ok(path) = std::str::from_utf8(path) else {
            unsupported += 1;
            continue;
        };
        let old_path = match old {
            Some(v) => match std::str::from_utf8(v) {
                Ok(v) => Some(v.to_owned()),
                Err(_) => {
                    unsupported += 1;
                    continue;
                }
            },
            None => None,
        };
        if files.len() < MAX_FILES {
            files.push(Changed {
                path: path.to_owned(),
                old_path,
                index: code,
                worktree: ' ',
                untracked: false,
                base: true,
                staged: Counts::zero(),
                working: Counts::zero(),
                additions: Some(0),
                deletions: Some(0),
                binary: false,
                diff_available: false,
            })
        }
    }
    Ok(Changes {
        files,
        total,
        unsupported,
    })
}
fn parse_numstat(bytes: &[u8]) -> GResult<HashMap<String, Counts>> {
    let mut rows = bytes.split(|&v| v == 0).peekable();
    let mut map = HashMap::new();
    while let Some(row) = rows.next() {
        if row.is_empty() {
            if rows.peek().is_some() {
                return Err(fail("Invalid Git statistics."));
            }
            break;
        }
        let mut fields = row.splitn(3, |&v| v == b'\t');
        let a = fields
            .next()
            .ok_or_else(|| fail("Invalid Git statistics."))?;
        let d = fields
            .next()
            .ok_or_else(|| fail("Invalid Git statistics."))?;
        let mut path = fields
            .next()
            .ok_or_else(|| fail("Invalid Git statistics."))?;
        if path.is_empty() {
            let _old = rows
                .next()
                .ok_or_else(|| fail("Incomplete Git rename statistics."))?;
            path = rows
                .next()
                .ok_or_else(|| fail("Incomplete Git rename statistics."))?;
        }
        let counts = Counts::from_num(a, d)?;
        if let Ok(path) = std::str::from_utf8(path) {
            map.insert(path.to_owned(), counts);
        }
    }
    Ok(map)
}
fn safe_path(root: &Path, raw: &str) -> Option<PathBuf> {
    if raw.is_empty()
        || raw.len() > 4096
        || raw.chars().any(|c| c.is_control())
        || !Path::new(raw)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let path = crate::routine::workspace_path(root, raw)?;
    if path == root {
        return None;
    }
    match fs::symlink_metadata(&path) {
        Ok(meta) if !meta.is_file() || meta.nlink() != 1 => None,
        Err(e) if e.kind() != ErrorKind::NotFound => None,
        _ => Some(path),
    }
}
fn eligible(root: &Path, file: &Changed) -> bool {
    safe_path(root, &file.path).is_some()
        && file
            .old_path
            .as_deref()
            .is_none_or(|old| safe_path(root, old).is_some())
}
fn line_count(bytes: &[u8]) -> u64 {
    bytes.iter().filter(|&&b| b == b'\n').count() as u64
        + u64::from(!bytes.is_empty() && bytes.last() != Some(&b'\n'))
}
fn untracked_counts(root: &Path, path: &str, budget: &mut usize) -> Counts {
    let Some(path) = safe_path(root, path) else {
        return Counts::default();
    };
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return Counts::default();
    };
    if meta.len() > DIFF_LIMIT.min(*budget) as u64 {
        return Counts::default();
    }
    let Ok(Some(bytes)) = read_local(&path, DIFF_LIMIT.min(*budget), false) else {
        return Counts::default();
    };
    *budget = budget.saturating_sub(bytes.len());
    if bytes.contains(&0) {
        return Counts::binary();
    }
    Counts {
        additions: Some(line_count(&bytes)),
        deletions: Some(0),
        binary: false,
    }
}
fn sum(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    Some(a?.saturating_add(b?))
}
pub async fn status(root: &Path, with_files: bool) -> GResult<Option<Value>> {
    let Some(snapshot) = Snapshot::create(root).await? else {
        return Ok(None);
    };
    let mut changes = snapshot.changes().await?;
    let staged = snapshot.numstat(true).await.ok();
    let working = snapshot.numstat(false).await.ok();
    let mut total_a = 0u64;
    let mut total_d = 0u64;
    let mut exact = changes.total == changes.files.len();
    let mut binary_files = 0usize;
    let mut staged_files = 0usize;
    let mut working_files = 0usize;
    let mut untracked_files = 0usize;
    let mut budget = UNTRACKED_BUDGET;
    for file in &mut changes.files {
        file.diff_available = eligible(&snapshot.root, file);
        if file.staged_changed() {
            staged_files += 1;
            file.staged = staged
                .as_ref()
                .and_then(|m| m.get(&file.path))
                .copied()
                .unwrap_or_default();
        }
        if file.working_changed() {
            working_files += 1;
            file.working = if file.untracked {
                untracked_files += 1;
                untracked_counts(&snapshot.root, &file.path, &mut budget)
            } else {
                working
                    .as_ref()
                    .and_then(|m| m.get(&file.path))
                    .copied()
                    .unwrap_or_default()
            };
        }
        file.binary = file.staged.binary || file.working.binary;
        if file.binary {
            binary_files += 1
        }
        file.additions = sum(file.staged.additions, file.working.additions);
        file.deletions = sum(file.staged.deletions, file.working.deletions);
        if let (Some(a), Some(d)) = (file.additions, file.deletions) {
            total_a = total_a.saturating_add(a);
            total_d = total_d.saturating_add(d)
        } else {
            exact = false
        }
    }
    let file_count = changes.total;
    let mut result = json!({
        "branch":snapshot.branch, "dirty":file_count>0,
        "additions":if exact{Some(total_a)}else{None}, "deletions":if exact{Some(total_d)}else{None},
        "counts_complete":exact,"file_count":file_count,
        "staged_files":staged_files,"working_files":working_files,"untracked_files":untracked_files,
        "binary_files":binary_files,"files_truncated":file_count>changes.files.len(),
        "unsupported_files":changes.unsupported, "read_only":true,
        "compare_base":snapshot.base_available.then_some(BASE_LABEL), "view":"working",
    });
    if with_files {
        result["files"] = json!(changes.files)
    }
    Ok(Some(result))
}

pub async fn compare(root: &Path) -> GResult<Value> {
    let snapshot = Snapshot::create(root)
        .await?
        .ok_or_else(|| fail("This workspace is not a Git repository."))?;
    let mut changes = snapshot.compare_changes().await?;
    let stats = snapshot.compare_numstat().await?;
    let mut a = 0u64;
    let mut d = 0u64;
    let mut binary_files = 0usize;
    let mut exact = changes.total == changes.files.len();
    for file in &mut changes.files {
        file.diff_available = eligible(&snapshot.root, file);
        file.staged = stats.get(&file.path).copied().unwrap_or_default();
        file.additions = file.staged.additions;
        file.deletions = file.staged.deletions;
        file.binary = file.staged.binary;
        if file.binary {
            binary_files += 1
        }
        if let (Some(x), Some(y)) = (file.additions, file.deletions) {
            a = a.saturating_add(x);
            d = d.saturating_add(y)
        } else {
            exact = false
        }
    }
    Ok(
        json!({"branch":snapshot.branch,"dirty":changes.total>0,"file_count":changes.total,
        "additions":exact.then_some(a),"deletions":exact.then_some(d),"counts_complete":exact,
        "binary_files":binary_files,"files_truncated":changes.total>changes.files.len(),"unsupported_files":changes.unsupported,
        "files":changes.files,"read_only":true,"compare_base":BASE_LABEL,"view":"base"}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiffQuery {
    path: String,
    scope: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_page")]
    limit: usize,
}
fn default_page() -> usize {
    300
}
impl DiffQuery {
    pub fn path(&self) -> &str {
        &self.path
    }
    fn validate(&self) -> GResult<()> {
        if !matches!(
            self.scope.as_str(),
            "staged" | "working" | "untracked" | "base"
        ) || self.path.is_empty()
            || self.path.len() > 4096
            || self.limit == 0
            || self.limit > 500
            || self.offset > DIFF_LIMIT
        {
            return Err(fail("Invalid Git diff request."));
        }
        Ok(())
    }
}
fn visible(text: &str) -> String {
    let mut result = String::new();
    for c in text.chars() {
        if c != '\t'
            && (c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        {
            result.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            result.push(c)
        }
    }
    result
}
fn untracked_diff(root: &Path, path: &str) -> GResult<Vec<u8>> {
    let path_buf = safe_path(root, path).ok_or_else(|| fail("This file is restricted."))?;
    let bytes =
        read_local(&path_buf, DIFF_LIMIT, false)?.ok_or_else(|| fail("File disappeared."))?;
    if bytes.contains(&0) {
        return Ok(format!("Binary untracked file: {}\n", visible(path)).into_bytes());
    }
    let count = line_count(&bytes);
    let mut result =
        format!("diff --git a/{path} b/{path}\nnew file\n--- /dev/null\n+++ b/{path}\n")
            .into_bytes();
    if count == 0 {
        return Ok(result);
    }
    result.extend_from_slice(format!("@@ -0,0 +1,{count} @@\n").as_bytes());
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        result.push(b'+');
        result.extend_from_slice(line);
        if !line.ends_with(b"\n") {
            result.extend_from_slice(b"\n\\ No newline at end of file\n")
        }
    }
    Ok(result)
}
#[derive(Serialize)]
struct DiffLine {
    kind: &'static str,
    text: String,
    old: Option<u64>,
    new: Option<u64>,
    truncated: bool,
}
fn hunk_start(raw: &str) -> Option<(u64, u64)> {
    let mut parts = raw.strip_prefix("@@ -")?.split_whitespace();
    let old = parts.next()?.split(',').next()?.parse().ok()?;
    let new = parts
        .next()?
        .strip_prefix('+')?
        .split(',')
        .next()?
        .parse()
        .ok()?;
    Some((old, new))
}
fn page_diff(bytes: &[u8], q: &DiffQuery, truncated: bool) -> Value {
    let source = String::from_utf8_lossy(bytes);
    let mut old = None;
    let mut new = None;
    let mut rows = Vec::new();
    let mut size = 0usize;
    let mut next_offset = None;
    let total_lines = source.lines().count();
    for (index, line) in source.lines().enumerate() {
        let mut old_line = None;
        let mut new_line = None;
        let kind = if line.starts_with("diff --git ") {
            old = None;
            new = None;
            "meta"
        } else if let Some((a, b)) = hunk_start(line) {
            old = Some(a);
            new = Some(b);
            "hunk"
        } else if old.is_some() && new.is_some() && line.starts_with('+') {
            new_line = new;
            new = new.map(|v| v + 1);
            "add"
        } else if old.is_some() && new.is_some() && line.starts_with('-') {
            old_line = old;
            old = old.map(|v| v + 1);
            "del"
        } else if old.is_some() && new.is_some() && line.starts_with(' ') {
            old_line = old;
            new_line = new;
            old = old.map(|v| v + 1);
            new = new.map(|v| v + 1);
            "context"
        } else {
            "meta"
        };
        if index < q.offset {
            continue;
        }
        let mut text = visible(line);
        let mut line_truncated = false;
        if text.len() > 32 * 1024 {
            let mut end = 32 * 1024;
            while !text.is_char_boundary(end) {
                end -= 1
            }
            text.truncate(end);
            line_truncated = true;
        }
        if rows.len() >= q.limit || !rows.is_empty() && size + text.len() > 256 * 1024 {
            next_offset = Some(index);
            break;
        }
        size += text.len();
        rows.push(DiffLine {
            kind,
            text,
            old: old_line,
            new: new_line,
            truncated: line_truncated,
        });
    }
    json!({"path":q.path,"scope":q.scope,"lines":rows,"offset":q.offset,
        "next_offset":next_offset,"total_lines":total_lines,"truncated":truncated})
}

pub async fn diff(root: &Path, q: DiffQuery) -> GResult<Value> {
    q.validate()?;
    let snapshot = Snapshot::create(root)
        .await?
        .ok_or_else(|| fail("This workspace is not a Git repository."))?;
    let changes = if q.scope == "base" {
        snapshot.compare_changes().await?
    } else {
        snapshot.changes().await?
    };
    let file = changes
        .files
        .iter()
        .find(|f| f.path == q.path)
        .ok_or_else(|| {
            fail("That file is no longer in the changed-file list. Refresh Git status.")
        })?;
    if !eligible(&snapshot.root, file) {
        return Err(fail(
            "Diff unavailable for this restricted, linked or non-regular path.",
        ));
    }
    if q.scope == "untracked" {
        if !file.untracked {
            return Err(fail("That file is tracked; refresh Git status."));
        }
        let mut data = untracked_diff(&snapshot.root, &file.path)?;
        let truncated = data.len() > DIFF_LIMIT;
        if truncated {
            data.truncate(DIFF_LIMIT)
        }
        return Ok(page_diff(&data, &q, truncated));
    }
    if q.scope == "staged" && !file.staged_changed()
        || q.scope == "working" && (!file.working_changed() || file.untracked)
    {
        return Err(fail("No changes in that scope. Refresh Git status."));
    }
    let mut args = vec![
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--find-renames=50%",
        "--ignore-submodules=all",
        "--unified=3",
    ];
    if q.scope == "staged" {
        args.push("--cached")
    }
    if q.scope == "base" {
        args.push(BASE_RANGE)
    }
    args.push("--");
    if let Some(path) = file.old_path.as_deref() {
        args.push(path)
    }
    args.push(&file.path);
    let private_tree = snapshot._temp.path().join("tree");
    fs::create_dir_all(&private_tree).map_err(|_| fail("Could not prepare Git diff."))?;
    if q.scope == "working" {
        for raw in file.old_path.iter().chain(std::iter::once(&file.path)) {
            let original =
                safe_path(&snapshot.root, raw).ok_or_else(|| fail("This file is restricted."))?;
            if !absent(&original) {
                let mode = fs::symlink_metadata(&original)
                    .map_err(|_| fail("File disappeared."))?
                    .mode();
                let dest = private_tree.join(raw);
                write_copy(&original, &dest, DIFF_LIMIT, false).map_err(|_| {
                    fail("Working file exceeded the safe diff limit or changed during inspection.")
                })?;
                fs::set_permissions(dest, fs::Permissions::from_mode(mode & 0o777))
                    .map_err(|_| fail("Could not prepare Git diff."))?;
            }
            // Preserve repository-local attributes for EOL/encoding semantics without
            // executing configured filters (not present in the private Git config).
            let mut parent = Path::new(raw).parent();
            while let Some(relative) = parent {
                let source = snapshot.root.join(relative).join(".gitattributes");
                let dest = private_tree.join(relative).join(".gitattributes");
                write_copy(&source, &dest, 256 * 1024, true)?;
                parent = relative.parent();
            }
        }
    }
    let result = output(snapshot.command_for(&private_tree, &args), DIFF_LIMIT).await?;
    if result.code != 0 {
        return Err(fail("Git could not read this file's diff."));
    }
    Ok(page_diff(&result.bytes, &q, result.truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    fn git(root: &Path, args: &[&str]) {
        let out = Command::new("/usr/bin/git")
            .current_dir(root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    fn query(path: &str, scope: &str, offset: usize) -> DiffQuery {
        DiffQuery {
            path: path.into(),
            scope: scope.into(),
            offset,
            limit: 100,
        }
    }
    #[test]
    fn nul_stats_rename_and_binary() {
        let m = parse_numstat(b"2\t1\tspace here\0-\t-\t\0old\0new\0").unwrap();
        assert_eq!(m["space here"].additions, Some(2));
        assert!(m["new"].binary);
        let c = parse_status(b"R  new\0old\0 M space here\0?? untracked\0").unwrap();
        assert_eq!(c.files[0].old_path.as_deref(), Some("old"));
        assert!(c.files[2].untracked);
    }
    #[tokio::test]
    async fn real_status_staged_working_untracked_deleted_and_large_diff() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        git(root, &["init", "-b", "accord-fixture"]);
        fs::write(root.join("space file"), "first\nsecond\n").unwrap();
        fs::write(root.join("gone"), "delete\n").unwrap();
        git(root, &["add", "."]);
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-m",
                "fixture",
            ],
        );
        git(root, &["update-ref", BASE_REF, "HEAD"]);
        fs::write(root.join("committed.txt"), "base comparison\n").unwrap();
        git(root, &["add", "committed.txt"]);
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-m",
                "advance",
            ],
        );
        let comparison = compare(root).await.unwrap();
        assert_eq!(comparison["compare_base"], BASE_LABEL);
        assert_eq!(comparison["file_count"], 1);
        assert_eq!(comparison["additions"], 1);
        assert!(
            diff(root, query("committed.txt", "base", 0))
                .await
                .unwrap()
                .to_string()
                .contains("base comparison")
        );
        fs::write(root.join("space file"), "first\nchanged\n").unwrap();
        git(root, &["add", "--", "space file"]);
        fs::write(root.join("space file"), "first\nchanged\nworking\n").unwrap();
        fs::remove_file(root.join("gone")).unwrap();
        fs::write(
            root.join("new.txt"),
            (0..1500).map(|i| format!("line {i}\n")).collect::<String>(),
        )
        .unwrap();
        let index_before = fs::read(root.join(".git/index")).unwrap();
        let info = status(root, true).await.unwrap().unwrap();
        assert_eq!(info["branch"], "accord-fixture");
        assert_eq!(info["file_count"], 3);
        assert_eq!(info["additions"], 1502);
        assert_eq!(info["deletions"], 2);
        let first = diff(root, query("new.txt", "untracked", 0)).await.unwrap();
        assert_eq!(first["lines"].as_array().unwrap().len(), 100);
        assert_eq!(first["next_offset"], 100);
        let latter = diff(root, query("new.txt", "untracked", 100))
            .await
            .unwrap();
        assert_eq!(latter["offset"], 100);
        assert!(latter["lines"][0]["new"].as_u64().unwrap() > 90);
        let staged = diff(root, query("space file", "staged", 0)).await.unwrap();
        assert!(staged.to_string().contains("changed"));
        let work = diff(root, query("space file", "working", 0)).await.unwrap();
        assert!(work.to_string().contains("working"));
        let deleted = diff(root, query("gone", "working", 0)).await.unwrap();
        assert!(deleted.to_string().contains("delete"));
        assert!(diff(root, query("../secret", "working", 0)).await.is_err());
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index_before);
        assert!(!root.join(".git/index.lock").exists());
    }
    #[tokio::test]
    async fn packed_refs_rename_and_sensitive_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        git(root, &["init", "-b", "main"]);
        fs::write(root.join("old.txt"), "rename me\n").unwrap();
        git(root, &["add", "."]);
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-m",
                "fixture",
            ],
        );
        git(root, &["update-ref", BASE_REF, "HEAD"]);
        git(root, &["pack-refs", "--all"]);
        git(root, &["mv", "old.txt", "new.txt"]);
        // Repository-local executable external diff is never copied into the private config.
        git(
            root,
            &["config", "diff.external", "touch EXTERNAL_DIFF_EXECUTED"],
        );
        fs::write(root.join(".env"), "PRIVATE_FIXTURE_SECRET=x\n").unwrap();
        let data = status(root, true).await.unwrap().unwrap();
        assert_eq!(data["branch"], "main");
        assert_eq!(data["compare_base"], BASE_LABEL);
        let renamed = data["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == "new.txt")
            .unwrap();
        assert_eq!(renamed["old_path"], "old.txt");
        assert_eq!(renamed["additions"], 0);
        assert_eq!(renamed["deletions"], 0);
        let page = diff(root, query("new.txt", "staged", 0)).await.unwrap();
        assert!(page.to_string().contains("rename from old.txt"));
        assert!(!root.join("EXTERNAL_DIFF_EXECUTED").exists());
        assert!(diff(root, query(".env", "untracked", 0)).await.is_err());
    }
    #[tokio::test]
    async fn immediate_same_size_edits_are_not_lost() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        git(root, &["init", "-b", "main"]);
        fs::write(root.join("same-size.txt"), "one\n").unwrap();
        git(root, &["add", "."]);
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-m",
                "fixture",
            ],
        );
        fs::write(root.join("same-size.txt"), "two\n").unwrap();
        let data = status(root, true).await.unwrap().unwrap();
        assert_eq!(data["file_count"], 1, "{data}");
        assert_eq!(data["additions"], 1);
        assert_eq!(data["deletions"], 1);
    }
    #[tokio::test]
    async fn unborn_and_filtered_repo_fail_closed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        git(root, &["init", "-b", "new"]);
        fs::write(root.join("file"), "file\n").unwrap();
        let s = status(root, true).await.unwrap().unwrap();
        assert_eq!(s["branch"], "new");
        assert_eq!(s["additions"], 1);
        git(
            root,
            &["config", "filter.evil.clean", "touch MADE_BY_FILTER"],
        );
        fs::write(root.join(".gitattributes"), "* filter=evil\n").unwrap();
        assert!(
            status(root, true)
                .await
                .unwrap_err()
                .contains("filters/includes")
        );
        assert!(!root.join("MADE_BY_FILTER").exists());
    }
}
