//! Bounded file listing/search. Native fallback honors ignore files and
//! does not launch host executables in restricted modes.
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use accordcode_domain::Cancellation;
use ignore::{Walk, WalkBuilder};
use serde_json::Value;

use crate::tools::{ToolOutcome, ToolRuntime, load_text};

const ENTRY_LIMIT: usize = 30_000;
const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;
const MAX_OUTPUT: usize = 28_000;
const SEARCH_TIMEOUT: Duration = Duration::from_secs(15);

fn skip_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with('.')
        || matches!(
            name.as_str(),
            "target"
                | "node_modules"
                | "venv"
                | "secrets"
                | "__pycache__"
                | "credentials"
                | "id_rsa"
                | "id_ed25519"
                | "id_ecdsa"
        )
        || [".pem", ".key", ".p12", ".pfx", ".jks", ".keystore"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

fn skipped_relative(path: &Path) -> bool {
    path.components()
        .any(|part| part.as_os_str().to_str().is_none_or(skip_name))
}

fn walk(base: &Path, max_depth: Option<usize>) -> Walk {
    let mut builder = WalkBuilder::new(base);
    builder
        .hidden(true)
        .follow_links(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .require_git(false)
        .max_depth(max_depth)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|entry| {
            entry.depth() == 0
                || entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| !skip_name(name))
        });
    builder.build()
}

fn base_path(runtime: &ToolRuntime, input: &Value) -> Result<PathBuf, String> {
    let raw = input["path"].as_str().unwrap_or("");
    let base = runtime.read_path(raw)?;
    if !base.exists() {
        return Err(format!("Search path does not exist: {}", base.display()));
    }
    // Do not recursively enter an explicit excluded subtree inside the workspace.
    // Reading explicitly named files, when permitted, remains read_file's job.
    if base.strip_prefix(&runtime.root).is_ok_and(skipped_relative) {
        return Err(
            "Search path is in an ignored directory; use an exact read_file if authorized".into(),
        );
    }
    let canonical = base
        .canonicalize()
        .map_err(|e| format!("Cannot resolve search path: {e}"))?;
    if base.starts_with(&runtime.root)
        && !canonical.starts_with(&runtime.root)
        && !runtime
            .access
            .extra_dirs
            .iter()
            .any(|dir| canonical.starts_with(dir))
    {
        return Err(
            "Search path resolves outside the workspace; select the intended directory explicitly"
                .into(),
        );
    }
    if canonical
        .strip_prefix(&runtime.root)
        .is_ok_and(skipped_relative)
    {
        return Err("Search path resolves to an ignored directory".into());
    }
    Ok(canonical)
}

fn display(runtime: &ToolRuntime, path: &Path) -> String {
    path.strip_prefix(&runtime.root)
        .unwrap_or(path)
        .to_string_lossy()
        .chars()
        .flat_map(|c| {
            if c.is_control() {
                c.escape_default().to_string().chars().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

fn row_text(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.trim_end_matches(['\r', '\n']).chars();
    for ch in chars.by_ref().take(1000) {
        if !ch.is_control() || ch == '\t' {
            out.push(ch);
        } else {
            out.push_str(&ch.escape_default().to_string());
        }
    }
    if chars.next().is_some() {
        out.push_str("… [line truncated]");
    }
    out
}

struct Results {
    rows: Vec<String>,
    bytes: usize,
    truncated: bool,
    max: usize,
}
impl Results {
    fn new(max: usize) -> Self {
        Self {
            rows: Vec::new(),
            bytes: 0,
            truncated: false,
            max,
        }
    }
    fn push(&mut self, row: String) -> bool {
        if self.rows.len() >= self.max || self.bytes.saturating_add(row.len() + 1) > MAX_OUTPUT {
            self.truncated = true;
            return false;
        }
        self.bytes += row.len() + 1;
        self.rows.push(row);
        true
    }
    fn finish(self, empty: &str, notice: &str) -> ToolOutcome {
        let mut output = if self.rows.is_empty() {
            empty.to_owned()
        } else {
            self.rows.join("\n")
        };
        if self.truncated {
            output.push('\n');
            output.push_str(notice);
        }
        ToolOutcome::ok(output)
    }
}

/// Simple *, ** and ? matcher without exponential recursive backtracking.
fn glob_match(pattern: &str, value: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let chars: Vec<char> = value.chars().collect();
    let mut prev = vec![false; chars.len() + 1];
    prev[0] = true;
    let mut p = 0;
    while p < pattern.len() {
        let mut next = vec![false; chars.len() + 1];
        match pattern[p] {
            '*' if pattern.get(p + 1) == Some(&'*') => {
                p += 1;
                if pattern.get(p + 1) == Some(&'/') {
                    // A globstar-directory consumes zero or several complete path components.
                    p += 1;
                    next.clone_from(&prev);
                    let mut reachable = prev[0];
                    for i in 1..=chars.len() {
                        if reachable && chars[i - 1] == '/' {
                            next[i] = true;
                        }
                        reachable |= prev[i];
                    }
                } else {
                    let mut reachable = false;
                    for i in 0..=chars.len() {
                        reachable |= prev[i];
                        next[i] = reachable;
                    }
                }
            }
            '*' => {
                next[0] = prev[0];
                for i in 1..=chars.len() {
                    next[i] = prev[i] || (chars[i - 1] != '/' && next[i - 1]);
                }
            }
            '?' => {
                for i in 1..=chars.len() {
                    next[i] = prev[i - 1] && chars[i - 1] != '/';
                }
            }
            ch => {
                for i in 1..=chars.len() {
                    next[i] = prev[i - 1] && chars[i - 1] == ch;
                }
            }
        }
        prev = next;
        p += 1;
    }
    prev[chars.len()]
}

fn pattern_matches(pattern: &str, base: &Path, path: &Path) -> bool {
    let relative = path.strip_prefix(base).unwrap_or(path).to_string_lossy();
    if pattern.contains('/') {
        glob_match(pattern, &relative)
    } else {
        path.file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| glob_match(pattern, name))
    }
}

pub(crate) fn glob(
    runtime: &ToolRuntime,
    input: &Value,
    cancellation: &Cancellation,
) -> ToolOutcome {
    let Some(pattern) = input["pattern"]
        .as_str()
        .filter(|p| !p.is_empty() && p.chars().count() <= 256)
    else {
        return ToolOutcome::error("glob requires a nonempty pattern of at most 256 characters");
    };
    let base = match base_path(runtime, input) {
        Ok(path) => path,
        Err(e) => return ToolOutcome::error(e),
    };
    let start = Instant::now();
    let mut results = Results::new(500);
    for (i, entry) in walk(&base, None).enumerate() {
        if cancellation.is_cancelled() {
            return ToolOutcome::error("glob cancelled");
        }
        if i >= ENTRY_LIMIT || start.elapsed() >= SEARCH_TIMEOUT {
            results.truncated = true;
            break;
        }
        let Ok(entry) = entry else {
            results.truncated = true;
            continue;
        };
        if entry.file_type().is_some_and(|kind| kind.is_file())
            && pattern_matches(pattern, &base, entry.path())
            && !results.push(display(runtime, entry.path()))
        {
            break;
        }
    }
    results.finish(
        "No files matched.",
        "… Results limited; narrow the path or pattern.",
    )
}

pub(crate) fn list(
    runtime: &ToolRuntime,
    input: &Value,
    cancellation: &Cancellation,
) -> ToolOutcome {
    let base = match base_path(runtime, input) {
        Ok(path) => path,
        Err(e) => return ToolOutcome::error(e),
    };
    if !base.is_dir() {
        return ToolOutcome::error("list requires a directory");
    }
    let depth = input["depth"].as_u64().unwrap_or(2).clamp(1, 8) as usize;
    let max = input["max_results"].as_u64().unwrap_or(200).clamp(1, 500) as usize;
    let start = Instant::now();
    let mut results = Results::new(max);
    for (i, entry) in walk(&base, Some(depth)).enumerate() {
        if cancellation.is_cancelled() {
            return ToolOutcome::error("list cancelled");
        }
        if i >= ENTRY_LIMIT || start.elapsed() >= SEARCH_TIMEOUT {
            results.truncated = true;
            break;
        }
        let Ok(entry) = entry else {
            results.truncated = true;
            continue;
        };
        if entry.depth() == 0 {
            continue;
        }
        let Some(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_file() && !kind.is_dir() {
            continue;
        }
        if !results.push(format!(
            "{}{}",
            display(runtime, entry.path()),
            if kind.is_dir() { "/" } else { "" }
        )) {
            break;
        }
    }
    results.finish(
        "Directory contains no visible entries.",
        "… Listing limited; narrow the path or increase max_results.",
    )
}

pub(crate) fn grep(
    runtime: &ToolRuntime,
    input: &Value,
    cancellation: &Cancellation,
    deny: &[String],
) -> ToolOutcome {
    let Some(pattern) = input["pattern"]
        .as_str()
        .filter(|p| !p.is_empty() && p.len() <= 4096 && !p.contains(['\0', '\n', '\r']))
    else {
        return ToolOutcome::error("grep requires a nonempty one-line pattern up to 4096 bytes");
    };
    let base = match base_path(runtime, input) {
        Ok(path) => path,
        Err(e) => return ToolOutcome::error(e),
    };
    let case_sensitive = input["case_sensitive"].as_bool().unwrap_or(true);
    let filter = input["glob"].as_str().filter(|value| !value.is_empty());
    let regex = if input["regex"] == true {
        match regex::RegexBuilder::new(pattern)
            .case_insensitive(!case_sensitive)
            .size_limit(2 * 1024 * 1024)
            .dfa_size_limit(2 * 1024 * 1024)
            .nest_limit(64)
            .build()
        {
            Ok(regex) => Some(regex),
            Err(error) => {
                return ToolOutcome::error(format!("Invalid or oversized regex: {error}"));
            }
        }
    } else {
        None
    };
    let max = input["max_results"].as_u64().unwrap_or(200).clamp(1, 2000) as usize;
    let notice = format!("Results limited to {max} or search budget; narrow the path or pattern.");
    // Do not launch a PATH-resolved executable in restricted modes. In-process
    // search cannot bypass sandbox or no-network through hostile executables.
    if regex.is_none()
        && deny.is_empty()
        && runtime.access.sandbox.is_none()
        && !runtime.access.full_access
        && !runtime.access.no_network
        && !runtime.read_only
        && let Some(result) = grep_rg(
            runtime,
            &base,
            pattern,
            filter,
            case_sensitive,
            max,
            cancellation,
            &notice,
        )
    {
        return result;
    }
    grep_rust(
        runtime,
        &base,
        pattern,
        filter,
        case_sensitive,
        max,
        cancellation,
        &notice,
        regex.as_ref(),
        deny,
    )
}

#[allow(clippy::too_many_arguments)]
fn grep_rg(
    runtime: &ToolRuntime,
    base: &Path,
    pattern: &str,
    filter: Option<&str>,
    case_sensitive: bool,
    max: usize,
    cancellation: &Cancellation,
    notice: &str,
) -> Option<ToolOutcome> {
    let mut cmd = Command::new("rg");
    cmd.current_dir(&runtime.root)
        .args([
            "--no-config",
            "--json",
            "--fixed-strings",
            "--line-number",
            "--with-filename",
            "--no-follow",
            "--no-ignore-global",
            "--no-require-git",
            "--max-filesize",
            "2M",
            "--sort",
            "path",
        ])
        .arg(if case_sensitive {
            "--case-sensitive"
        } else {
            "--ignore-case"
        })
        .arg(format!("--max-count={}", max + 1));
    // Filter returned paths with our own glob matcher. A positive --glob
    // could override .gitignore entries in ripgrep, exposing ignored files.
    for excluded in [
        "!**/target/**",
        "!**/node_modules/**",
        "!**/venv/**",
        "!**/secrets/**",
        "!**/credentials/**",
        "!**/__pycache__/**",
        "!**/*.pem",
        "!**/*.key",
        "!**/*.p12",
        "!**/*.pfx",
        "!**/*.jks",
        "!**/*.keystore",
        "!**/.*",
        "!**/.*/**",
    ] {
        cmd.arg(format!("--glob={excluded}"));
    }
    let mut child = cmd
        .arg("--")
        .arg(pattern)
        .arg(base)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::sync_channel::<Result<Vec<u8>, ()>>(16);
    let reader = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = Vec::new();
            // A maliciously long JSON record cannot allocate without bound.
            match (&mut reader)
                .take(256 * 1024 + 1)
                .read_until(b'\n', &mut line)
            {
                Ok(0) => break,
                Ok(_) if line.len() <= 256 * 1024 => {
                    if tx.send(Ok(line)).is_err() {
                        break;
                    }
                }
                _ => {
                    let _ = tx.send(Err(()));
                    break;
                }
            }
        }
    });
    let mut results = Results::new(max);
    let start = Instant::now();
    let mut complete = false;
    let mut fallback = false;
    let mut events = 0usize;
    loop {
        if cancellation.is_cancelled() || start.elapsed() >= SEARCH_TIMEOUT || events >= ENTRY_LIMIT
        {
            results.truncated = true;
            break;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(Ok(line)) => {
                events += 1;
                let Ok(event) = serde_json::from_slice::<Value>(&line) else {
                    fallback = true;
                    break;
                };
                if event["type"] != "match" {
                    continue;
                }
                let data = &event["data"];
                let Some(path) = data["path"]["text"].as_str().map(PathBuf::from) else {
                    continue;
                };
                let path = if path.is_absolute() {
                    path
                } else {
                    runtime.root.join(path)
                };
                // Defense in depth: do not expose sensitive paths even when ripgrep's
                // ignore rules or path overrides differ from the fallback.
                if path.strip_prefix(base).is_ok_and(skipped_relative)
                    || filter.is_some_and(|glob| !pattern_matches(glob, base, &path))
                {
                    continue;
                }
                let (Some(line_no), Some(text)) =
                    (data["line_number"].as_u64(), data["lines"]["text"].as_str())
                else {
                    continue;
                };
                if !results.push(format!(
                    "{}:{line_no}:{}",
                    display(runtime, &path),
                    row_text(text)
                )) {
                    break;
                }
            }
            Ok(Err(())) => {
                fallback = true;
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                complete = true;
                break;
            }
        }
    }
    drop(rx);
    // The child runs in a separate process group. Clean it up on a result
    // limit, cancellation, timeout, or malformed output; never wait forever
    // on a PATH executable that closed stdout but did not exit.
    let stop = |child: &mut std::process::Child| {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(child.id() as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
        let _ = child.kill();
        let _ = child.wait();
    };
    let status = if !complete {
        stop(&mut child);
        None
    } else {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if start.elapsed() < SEARCH_TIMEOUT && !cancellation.is_cancelled() => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                _ => {
                    stop(&mut child);
                    results.truncated = true;
                    break None;
                }
            }
        }
    };
    // EOF guarantees a normal reader join. On forced stop it may be waiting
    // for an escaped descendant; dropping the receiver/handle prevents the
    // agent itself from being held hostage by that descriptor.
    if complete {
        let _ = reader.join();
    } else {
        drop(reader);
    }
    if cancellation.is_cancelled() {
        return Some(ToolOutcome::error("grep cancelled"));
    }
    if fallback || (complete && !status.is_some_and(|s| matches!(s.code(), Some(0 | 1)))) {
        return None;
    }
    Some(results.finish("No matches.", notice))
}

#[allow(clippy::too_many_arguments)]
fn grep_rust(
    runtime: &ToolRuntime,
    base: &Path,
    pattern: &str,
    filter: Option<&str>,
    case_sensitive: bool,
    max: usize,
    cancellation: &Cancellation,
    notice: &str,
    regex: Option<&regex::Regex>,
    deny: &[String],
) -> ToolOutcome {
    let needle = if case_sensitive {
        pattern.to_owned()
    } else {
        pattern.to_lowercase()
    };
    let start = Instant::now();
    let mut results = Results::new(max);
    'files: for (i, entry) in walk(base, None).enumerate() {
        if cancellation.is_cancelled() {
            return ToolOutcome::error("grep cancelled");
        }
        if i >= ENTRY_LIMIT || start.elapsed() >= SEARCH_TIMEOUT {
            results.truncated = true;
            break;
        }
        let Ok(entry) = entry else {
            results.truncated = true;
            continue;
        };
        let path = entry.path();
        if !entry.file_type().is_some_and(|kind| kind.is_file())
            || filter.is_some_and(|glob| !pattern_matches(glob, base, path))
        {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            continue;
        };
        if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_TEXT_BYTES as u64 {
            continue;
        }
        // Re-check the sandbox-resolved target after walking; directory symlinks
        // are not followed and files replaced between walk/read are rejected.
        let Ok(resolved) = runtime.read_path(path.to_str().unwrap_or("")) else {
            continue;
        };
        if resolved != path {
            continue;
        }
        // A recursive search must not bypass exact read_file denies.
        if deny.iter().any(|rule| {
            let item = serde_json::json!({"path":path});
            crate::tools::rule_matches(rule, "read_file", &item)
                || crate::tools::path_denied(rule, "read_file", &item, &runtime.root)
                || crate::tools::path_denied(rule, "grep", &item, &runtime.root)
        }) {
            continue;
        }
        let Ok(text) = load_text(path, MAX_TEXT_BYTES) else {
            continue;
        };
        let file = display(runtime, path);
        for (line_no, line) in text.lines().enumerate() {
            if line_no % 256 == 0 {
                if cancellation.is_cancelled() {
                    return ToolOutcome::error("grep cancelled");
                }
                if start.elapsed() >= SEARCH_TIMEOUT {
                    results.truncated = true;
                    break 'files;
                }
            }
            let matched = if let Some(regex) = regex {
                regex.is_match(line)
            } else if case_sensitive {
                line.contains(&needle)
            } else {
                line.to_lowercase().contains(&needle)
            };
            if matched && !results.push(format!("{file}:{}:{}", line_no + 1, row_text(line))) {
                break 'files;
            }
        }
    }
    results.finish("No matches.", notice)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn globstar_matches_only_complete_components() {
        assert!(glob_match("**/*.rs", "main.rs"));
        assert!(glob_match("**/*.rs", "src/nested/main.rs"));
        assert!(glob_match("a/**/b?", "a/b1"));
        assert!(glob_match("a/**/b?", "a/x/y/b1"));
        assert!(!glob_match("**/a", "ba"));
        assert!(!glob_match("a/*.rs", "a/x/main.rs"));
        assert!(!glob_match("a/?", "a//"));
    }
}
