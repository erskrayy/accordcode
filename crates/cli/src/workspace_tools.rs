//! Compact, first-class project inspection tools for agent workflows.
//! All file reads are bounded and workspace-scoped; Git launches only fixed,
//! read-only arguments through AccordCode's private no-network routine sandbox.
use std::{
    fs,
    path::{Path, PathBuf},
};

use accordcode_domain::Cancellation;
use serde_json::Value;

use crate::{
    routine,
    tools::{ToolOutcome, ToolRuntime, load_text},
};

const MAX_TEXT: usize = 4 * 1024 * 1024;
const MAX_BATCH_OUTPUT: usize = 48 * 1024;
const MAX_OUTLINE_OUTPUT: usize = 20 * 1024;

fn project_file(root: &Path, raw: &str) -> Result<PathBuf, String> {
    let path = routine::workspace_path(root, raw)
        .ok_or("Path is outside the primary workspace, sensitive, symlinked, or hard-linked")?;
    let metadata = fs::symlink_metadata(&path).map_err(|e| format!("Cannot access file: {e}"))?;
    if !metadata.is_file() || path.canonicalize().ok().as_deref() != Some(&path) {
        return Err("Expected a regular project file".into());
    }
    Ok(path)
}

fn escaped(s: &str, chars: usize) -> String {
    let mut result = String::new();
    let mut iter = s.chars();
    for c in iter.by_ref().take(chars) {
        if c.is_control() && c != '\t' {
            result.extend(c.escape_default());
        } else {
            result.push(c)
        }
    }
    if iter.next().is_some() {
        result.push_str("… [truncated line]");
    }
    result
}

fn readable_text(path: &Path) -> Result<String, String> {
    // Notebooks, PDFs and images have dedicated single-file handling. Do not
    // accidentally expose notebook cell outputs or binary data in a batch.
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "ipynb" | "pdf" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "svgz"
        )
    }) {
        return Err("Use read_file for notebooks, documents and images".into());
    }
    load_text(path, MAX_TEXT)
}

pub(crate) fn read_files(
    runtime: &ToolRuntime,
    input: &Value,
    cancel: &Cancellation,
) -> ToolOutcome {
    let Some(files) = input["files"]
        .as_array()
        .filter(|v| (1..=8).contains(&v.len()))
    else {
        return ToolOutcome::error("read_files requires 1–8 file ranges");
    };
    // Pre-validate every path before reading any data. Missing files are
    // reported individually, but a forbidden path fails the entire request.
    for item in files {
        let Some(raw) = item["path"].as_str() else {
            return ToolOutcome::error("Invalid path");
        };
        if routine::workspace_path(&runtime.root, raw).is_none() {
            return ToolOutcome::error("Batch contains a restricted or out-of-workspace path");
        }
    }
    let mut output = String::new();
    let mut ok = 0usize;
    for (index, item) in files.iter().enumerate() {
        if cancel.is_cancelled() {
            return ToolOutcome::error("read_files cancelled");
        }
        let raw = item["path"].as_str().unwrap_or("");
        let path_label = escaped(raw, 512);
        let remaining = MAX_BATCH_OUTPUT.saturating_sub(output.len());
        let cap = remaining / (files.len() - index);
        let result = project_file(&runtime.root, raw).and_then(|p| readable_text(&p));
        let content = match result {
            Ok(content) => content,
            Err(error) => {
                let row = format!("=== {path_label} | ERROR: {} ===\n", escaped(&error, 200));
                if row.len() <= cap {
                    output.push_str(&row);
                }
                continue;
            }
        };
        let total = content.lines().count();
        let start = item["offset"]
            .as_u64()
            .unwrap_or(1)
            .clamp(1, usize::MAX as u64) as usize;
        let limit = item["limit"].as_u64().unwrap_or(120).clamp(1, 300) as usize;
        let label = format!("=== {path_label} | requested line {start}, {total} total ===\n");
        if label.len() + 100 >= cap {
            return ToolOutcome::error("Batch result budget exhausted");
        }
        output.push_str(&label);
        let mut next = start;
        if start > total {
            output.push_str("No lines in requested range.\n");
        } else {
            let beginning = output.len();
            for (i, line) in content.lines().skip(start - 1).take(limit).enumerate() {
                if cancel.is_cancelled() {
                    return ToolOutcome::error("read_files cancelled");
                }
                let row = format!("{:>6} | {}\n", start + i, escaped(line, 2000));
                if output.len() - beginning + row.len() + label.len() + 100 > cap {
                    break;
                }
                output.push_str(&row);
                next = start + i + 1;
            }
            if next <= total {
                output.push_str(&format!("… continue with offset={next}\n"));
            }
        }
        ok += 1;
    }
    if ok == 0 {
        return ToolOutcome::error(output);
    }
    ToolOutcome::ok(output)
}

/// Exact file metadata; optional streaming hash without loading content into the
/// context or creating a copy. Large files stop at an explicit 512 MiB limit.
pub(crate) fn file_stat(
    runtime: &ToolRuntime,
    input: &Value,
    cancel: &Cancellation,
) -> ToolOutcome {
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
        time::UNIX_EPOCH,
    };
    let raw = input["path"].as_str().unwrap_or("");
    let path = match project_file(&runtime.root, raw) {
        Ok(p) => p,
        Err(e) => return ToolOutcome::error(e),
    };
    let mut file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOFOLLOW)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) => return ToolOutcome::error(format!("Cannot open file: {e}")),
    };
    let before = match file.metadata() {
        Ok(m) if m.is_file() && m.nlink() == 1 => m,
        _ => return ToolOutcome::error("Expected a regular non-linked file"),
    };
    let mut output = serde_json::json!({
        "path":raw,"size_bytes":before.len(),
        "modified_unix_ms":before.modified().ok().and_then(|v|v.duration_since(UNIX_EPOCH).ok())
            .map(|v| v.as_millis().min(u64::MAX as u128) as u64),
        "executable":before.mode()&0o111 != 0
    });
    if input["sha256"] == true {
        const MAX_HASH: u64 = 512 * 1024 * 1024;
        if before.len() > MAX_HASH {
            return ToolOutcome::error("SHA-256 request exceeds the 512 MiB limit");
        }
        let mut digest = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
        let mut buffer = vec![0u8; 256 * 1024];
        let mut bytes = 0u64;
        loop {
            if cancel.is_cancelled() {
                return ToolOutcome::error("file_stat cancelled");
            }
            let n = match file.read(&mut buffer) {
                Ok(n) => n,
                Err(e) => return ToolOutcome::error(format!("Hash read failed: {e}")),
            };
            if n == 0 {
                break;
            }
            bytes = bytes.saturating_add(n as u64);
            if bytes > MAX_HASH {
                return ToolOutcome::error("File grew beyond SHA-256 limit");
            }
            digest.update(&buffer[..n]);
        }
        let after = match file.metadata() {
            Ok(m) => m,
            Err(e) => return ToolOutcome::error(e.to_string()),
        };
        if bytes != before.len()
            || before.len() != after.len()
            || before.mtime() != after.mtime()
            || before.mtime_nsec() != after.mtime_nsec()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
            || fs::symlink_metadata(&path)
                .ok()
                .is_none_or(|m| m.ino() != after.ino() || m.dev() != after.dev() || !m.is_file())
        {
            return ToolOutcome::error("File changed during hashing; retry");
        }
        let hash = digest
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        output["sha256"] = serde_json::Value::String(hash);
    }
    if cancel.is_cancelled() {
        return ToolOutcome::error("file_stat cancelled");
    }
    ToolOutcome::ok(output.to_string())
}

fn strip_modifiers(mut s: &str) -> &str {
    loop {
        if let Some(rest) = s
            .strip_prefix("pub(")
            .and_then(|v| v.split_once(')').map(|(_, r)| r))
        {
            s = rest.trim_start();
            continue;
        }
        let Some((word, rest)) = s.split_once(char::is_whitespace) else {
            break;
        };
        if matches!(
            word,
            "pub"
                | "public"
                | "private"
                | "protected"
                | "internal"
                | "static"
                | "async"
                | "unsafe"
                | "export"
                | "default"
                | "abstract"
                | "final"
                | "open"
                | "override"
                | "inline"
                | "suspend"
                | "sealed"
                | "data"
                | "readonly"
                | "extern"
                | "virtual"
                | "constexpr"
                | "consteval"
                | "friend"
                | "declare"
        ) {
            s = rest.trim_start();
        } else {
            break;
        }
    }
    s
}

fn begins(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| {
        s.strip_prefix(w)
            .is_some_and(|r| r.starts_with(char::is_whitespace))
    })
}

fn declaration(line: &str, ext: &str) -> bool {
    let s = strip_modifiers(line.trim_start());
    if s.is_empty()
        || s.starts_with("//")
        || s.starts_with("/*")
        || s.starts_with('*')
        || s.starts_with("#!")
        || s.starts_with('#') && !matches!(ext, "md" | "markdown")
    {
        return false;
    }
    match ext {
        "rs" => begins(
            s,
            &[
                "fn", "struct", "enum", "trait", "impl", "mod", "type", "union", "const",
            ],
        ),
        "py" | "pyi" => begins(s, &["def", "class"]),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" => {
            begins(
                s,
                &[
                    "function",
                    "class",
                    "interface",
                    "type",
                    "enum",
                    "namespace",
                ],
            ) || (begins(s, &["const", "let", "var"]) && s.contains("=>"))
        }
        "kt" | "kts" => begins(
            s,
            &["fun", "class", "interface", "enum", "object", "typealias"],
        ),
        "go" => begins(s, &["func", "type"]),
        "rb" => begins(s, &["def", "class", "module"]),
        "sh" | "bash" => s.starts_with("function ") || (s.contains("()") && s.ends_with('{')),
        "md" | "markdown" => s.starts_with('#') && s.trim_start_matches('#').starts_with(' '),
        "toml" | "ini" => s.starts_with('[') && s.ends_with(']'),
        "java" | "cs" | "c" | "h" | "cpp" | "hpp" | "cc" | "cxx" | "hh" | "swift" => {
            begins(
                s,
                &[
                    "class",
                    "interface",
                    "enum",
                    "struct",
                    "union",
                    "namespace",
                    "protocol",
                    "func",
                    "extension",
                ],
            ) || (s.contains('(')
                && s.contains(')')
                && s.ends_with('{')
                && !begins(s, &["if", "for", "while", "switch", "catch", "return"])
                && !["if(", "for(", "while(", "switch(", "catch("]
                    .iter()
                    .any(|p| s.starts_with(p))
                && !s.starts_with('(')
                && !s.starts_with(')')
                && !s.starts_with('{'))
        }
        _ => false,
    }
}

fn supported_outline(ext: &str) -> bool {
    matches!(
        ext,
        "rs" | "py"
            | "pyi"
            | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "mjs"
            | "cjs"
            | "kt"
            | "kts"
            | "go"
            | "rb"
            | "sh"
            | "bash"
            | "md"
            | "markdown"
            | "toml"
            | "ini"
            | "java"
            | "cs"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "cc"
            | "cxx"
            | "hh"
            | "swift"
    )
}

pub(crate) fn file_outline(
    runtime: &ToolRuntime,
    input: &Value,
    cancel: &Cancellation,
) -> ToolOutcome {
    let raw = input["path"].as_str().unwrap_or("");
    let path = match project_file(&runtime.root, raw) {
        Ok(p) => p,
        Err(e) => return ToolOutcome::error(e),
    };
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !supported_outline(&ext) {
        return ToolOutcome::error(
            "Unsupported outline format; use read_file, grep, or lsp instead",
        );
    }
    let content = match readable_text(&path) {
        Ok(c) => c,
        Err(e) => return ToolOutcome::error(e),
    };
    let start = input["offset"]
        .as_u64()
        .unwrap_or(1)
        .clamp(1, usize::MAX as u64) as usize;
    let limit = input["max_results"].as_u64().unwrap_or(100).clamp(1, 300) as usize;
    let total = content.lines().count();
    let mut output = format!(
        "{}: {total} lines · lexical outline (not a parser/LSP).\n",
        escaped(raw, 512)
    );
    let mut hits = 0;
    let mut in_comment = false;
    for (index, line) in content.lines().enumerate() {
        if cancel.is_cancelled() {
            return ToolOutcome::error("file_outline cancelled");
        }
        let trimmed = line.trim_start();
        // Track full-line block comments from line 1 even when paging.
        if in_comment {
            if trimmed.contains("*/") {
                in_comment = false;
            }
            continue;
        }
        if trimmed.starts_with("/*") {
            if !trimmed.contains("*/") {
                in_comment = true;
            }
            continue;
        }
        if index + 1 < start || !declaration(line, &ext) {
            continue;
        }
        let row = format!("{:>6} | {}\n", index + 1, escaped(line, 280));
        if hits >= limit || output.len() + row.len() + 100 > MAX_OUTLINE_OUTPUT {
            output.push_str(&format!("… continue with offset={}\n", index + 1));
            return ToolOutcome::ok(output);
        }
        output.push_str(&row);
        hits += 1;
    }
    if hits == 0 {
        output.push_str("No declaration candidates in this range.\n");
    }
    ToolOutcome::ok(output)
}

fn check_git_metadata(root: &Path) -> Result<(), String> {
    let dir = root.join(".git");
    let meta = fs::symlink_metadata(&dir)
        .map_err(|_| "Select the repository root (.git directory required)")?;
    if !meta.is_dir()
        || meta.file_type().is_symlink()
        || dir.canonicalize().ok().as_deref() != Some(&dir)
    {
        return Err(
            "Git worktree links and external metadata are not supported by this restricted tool"
                .into(),
        );
    }
    if dir.join("objects/info/alternates").exists() {
        return Err(
            "Repositories with external object alternates require explicit terminal inspection"
                .into(),
        );
    }
    for path in [dir.join("config"), dir.join("config.worktree")] {
        if !path.exists() {
            continue;
        }
        if path.canonicalize().ok().as_deref() != Some(&path) {
            return Err("Linked Git configuration is unsupported".into());
        }
        let content =
            load_text(&path, 256 * 1024).map_err(|_| "Cannot safely inspect Git configuration")?;
        for line in content.lines() {
            let lower = line.trim_start().to_ascii_lowercase();
            // The sandbox still protects all executions. Reject executable
            // clean filters and external include files before constructing argv.
            if lower
                .split_once('=')
                .is_some_and(|(key, _)| key.trim() == "worktree")
            {
                return Err(
                    "Redirected Git working trees require explicit terminal inspection".into(),
                );
            }
            if let Some(section) = lower.strip_prefix('[') {
                let key = section
                    .trim_start()
                    .split(|c: char| c == ']' || c == '.' || c.is_whitespace())
                    .next()
                    .unwrap_or("");
                if matches!(key, "filter" | "include" | "includeif") {
                    return Err("Git inspection refuses configured filters/includes; use the terminal with explicit approval".into());
                }
            }
        }
    }
    Ok(())
}

/// Construct only exact argv, never model-provided commands. The actual
/// execution is via run_routine, which is read-only and networkless.
pub(crate) fn git_command(root: &Path, input: &Value) -> Result<routine::RoutineCommand, String> {
    let canonical = root
        .canonicalize()
        .map_err(|_| "Cannot resolve workspace")?;
    if canonical != root || !crate::tools::safe_workspace(&canonical) {
        return Err("Git inspection requires an unchanged non-system workspace".into());
    }
    check_git_metadata(root)?;
    let action = input["action"]
        .as_str()
        .ok_or("git_inspect requires action")?;
    let path = if let Some(raw) = input["path"].as_str() {
        let p = routine::workspace_path(root, raw).ok_or("Restricted Git path")?;
        if p == root {
            return Err("Use a specific relative file or directory".into());
        }
        if action == "diff" && !p.is_file() {
            return Err(
                "Full diff requires an existing regular file; use diff_summary for deleted files"
                    .into(),
            );
        }
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if !meta.is_file() && !meta.is_dir() {
                return Err("Not a regular Git path".into());
            }
            if action == "diff" && !meta.is_file() {
                return Err("Full diff requires an exact file".into());
            }
        }
        let rel = p.strip_prefix(root).map_err(|_| "Restricted Git path")?;
        Some(rel.to_str().ok_or("Git path must be UTF-8")?.to_owned())
    } else {
        None
    };
    if action == "diff" && path.is_none() {
        return Err("Full diff requires path".into());
    }
    let mut args = [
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
        "color.ui=false",
        "-c",
        "diff.external=",
        "-c",
        "protocol.allow=never",
        "-c",
        "core.attributesFile=/dev/null",
    ]
    .map(str::to_owned)
    .to_vec();
    match action {
        "status" => args.extend(
            [
                "status",
                "--porcelain=v1",
                "--branch",
                "--ignore-submodules=all",
                "--untracked-files=normal",
            ]
            .map(str::to_owned),
        ),
        "diff_summary" | "diff" => {
            args.extend(
                [
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-color",
                    "--no-renames",
                    "--ignore-submodules=all",
                ]
                .map(str::to_owned),
            );
            if action == "diff_summary" {
                args.push("--stat".to_owned());
            } else {
                args.push("--unified=3".to_owned());
            }
            if input["staged"] == true {
                args.push("--cached".to_owned());
            }
        }
        "history" => {
            let limit = input["limit"].as_u64().unwrap_or(15).clamp(1, 30);
            args.extend(
                [
                    "log",
                    "--no-decorate",
                    "--no-show-signature",
                    "--no-color",
                    "--format=%h %s",
                ]
                .map(str::to_owned),
            );
            args.push(format!("--max-count={limit}"));
        }
        _ => return Err("Unsupported Git action".into()),
    }
    if let Some(path) = path {
        args.push("--".into());
        args.push(path);
    }
    Ok(routine::RoutineCommand {
        program: "/usr/bin/git",
        args,
        timeout_ms: 15_000,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::AppConfig,
        tools::{self, BashJobs, ToolAccess},
    };
    use serde_json::json;
    use std::{
        process::Command,
        sync::{Arc, Mutex},
    };

    fn runtime(root: &Path) -> ToolRuntime {
        ToolRuntime {
            output: None,
            access: ToolAccess::default(),
            jobs: Arc::new(Mutex::new(BashJobs::default())),
            root: root.canonicalize().unwrap(),
            todos: Default::default(),
            read_only: true,
        }
    }

    #[tokio::test]
    async fn batch_actual_dispatch_numbered_pages_and_partial_errors() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.rs"), "first\nsecond\nthird\nfourth\n").unwrap();
        fs::write(d.path().join("b.py"), "def beta():\n    return 42\n").unwrap();
        let rt = runtime(d.path());
        let result=tools::execute(&rt,"read_files",&json!({"files":[{"path":"a.rs","offset":2,"limit":2},{"path":"missing.txt"},{"path":"b.py"}]}),
            &Cancellation::default(),&AppConfig::default()).await;
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.output.contains("     2 | second") && result.output.contains("     3 | third")
        );
        assert!(!result.output.contains(" | first") && !result.output.contains(" | fourth"));
        assert!(
            result.output.contains("offset=4")
                && result.output.contains("missing.txt | ERROR")
                && result.output.contains("def beta()")
        );
        assert!(result.files_changed.is_empty() && result.image.is_none() && result.diff.is_none());
    }

    #[tokio::test]
    async fn batch_denies_entire_request_not_just_one_file() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("one.rs"), "SAFE_VISIBLE").unwrap();
        fs::write(d.path().join("private.rs"), "DONT_READ_THIS").unwrap();
        let mut cfg = AppConfig::default();
        cfg.permissions.deny.push(format!(
            "read_file:{}",
            d.path().join("private.rs").display()
        ));
        let rt = runtime(d.path());
        let result = tools::execute(
            &rt,
            "read_files",
            &json!({"files":[{"path":"one.rs"},{"path":"private.rs"}]}),
            &Cancellation::default(),
            &cfg,
        )
        .await;
        assert!(result.is_error);
        assert!(
            !result.output.contains("SAFE_VISIBLE") && !result.output.contains("DONT_READ_THIS")
        );
        let outline = tools::execute(
            &rt,
            "file_outline",
            &json!({"path":"private.rs"}),
            &Cancellation::default(),
            &cfg,
        )
        .await;
        assert!(outline.is_error && !outline.output.contains("DONT_READ_THIS"));
        assert!(tools::path_denied(
            "read_file:private.rs",
            "git_inspect",
            &json!({"action":"status"}),
            d.path()
        ));
        assert!(tools::path_denied(
            "read_files:private.rs",
            "read_files",
            &json!({"files":[{"path":"one.rs"},{"path":"private.rs"}]}),
            d.path()
        ));
    }

    #[tokio::test]
    async fn project_scope_secret_symlink_hardlink_cancellation() {
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("out"), "OUTSIDE_SENTINEL").unwrap();
        fs::write(d.path().join(".env"), "SECRET_SENTINEL").unwrap();
        fs::write(d.path().join("source.rs"), "PAGE_SENTINEL").unwrap();
        std::os::unix::fs::symlink(outside.path().join("out"), d.path().join("link")).unwrap();
        fs::hard_link(d.path().join("source.rs"), d.path().join("hard.rs")).unwrap();
        let rt = runtime(d.path());
        for path in [
            ".env",
            "link",
            "hard.rs",
            "../other",
            outside.path().join("out").to_str().unwrap(),
        ] {
            let r = tools::execute(
                &rt,
                "read_files",
                &json!({"files":[{"path":path}]}),
                &Cancellation::default(),
                &AppConfig::default(),
            )
            .await;
            assert!(r.is_error, "{path} {}", r.output);
            assert!(!r.output.contains("SENTINEL"));
        }
        let cancel = Cancellation::default();
        cancel.cancel();
        let r = tools::execute(
            &rt,
            "file_outline",
            &json!({"path":"source.rs"}),
            &cancel,
            &AppConfig::default(),
        )
        .await;
        assert!(r.is_error && r.output.contains("cancel"));
    }

    #[test]
    fn bounded_batch_and_no_notebook_output() {
        let d = tempfile::tempdir().unwrap();
        let long = "a".repeat(3000) + "\n";
        for i in 0..8 {
            fs::write(d.path().join(format!("{i}.txt")), long.repeat(300)).unwrap();
        }
        let files = (0..8)
            .map(|i| json!({"path":format!("{i}.txt"),"limit":300}))
            .collect::<Vec<_>>();
        let r = read_files(
            &runtime(d.path()),
            &json!({"files":files}),
            &Cancellation::default(),
        );
        assert!(!r.is_error && r.output.len() <= MAX_BATCH_OUTPUT);
        for i in 0..8 {
            assert!(r.output.contains(&format!("=== {i}.txt")));
        }
        assert!(r.output.contains("continue with offset="));
        fs::write(
            d.path().join("x.ipynb"),
            r#"{"outputs":["PRIVATE_CELL_OUTPUT"]}"#,
        )
        .unwrap();
        let r = read_files(
            &runtime(d.path()),
            &json!({"files":[{"path":"x.ipynb"}]}),
            &Cancellation::default(),
        );
        assert!(r.is_error && !r.output.contains("PRIVATE_CELL_OUTPUT"));
        fs::write(d.path().join("bytes.txt"), b"abc\0binary").unwrap();
        assert!(
            read_files(
                &runtime(d.path()),
                &json!({"files":[{"path":"bytes.txt"}]}),
                &Cancellation::default()
            )
            .is_error
        );
    }

    #[tokio::test]
    async fn outline_actual_dispatch_and_continuation() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("lib.rs"),"// fn skipped()\npub(crate) async fn alpha() {}\n/*\nfn hidden() {}\n*/\nstruct Thing;\nimpl Thing {\n    fn beta(&self) {}\n}\n").unwrap();
        let rt = runtime(d.path());
        let r = tools::execute(
            &rt,
            "file_outline",
            &json!({"path":"lib.rs","max_results":2}),
            &Cancellation::default(),
            &AppConfig::default(),
        )
        .await;
        assert!(
            !r.is_error
                && r.output.contains("2 | pub(crate) async fn alpha")
                && r.output.contains("6 | struct Thing")
        );
        assert!(
            r.output.contains("offset=7")
                && !r.output.contains("hidden()")
                && !r.output.contains("skipped()")
        );
        let second = tools::execute(
            &rt,
            "file_outline",
            &json!({"path":"lib.rs","offset":7}),
            &Cancellation::default(),
            &AppConfig::default(),
        )
        .await;
        assert!(
            second.output.contains("7 | impl Thing") && second.output.contains("8 |     fn beta")
        );
        fs::write(
            d.path().join("test.py"),
            "class A:\n    async def work(self):\n        return 2\n",
        )
        .unwrap();
        let py = file_outline(&rt, &json!({"path":"test.py"}), &Cancellation::default());
        assert!(py.output.contains("class A") && py.output.contains("async def work"));
    }

    #[test]
    fn schema_rejects_malformed_or_effectful_arguments() {
        for (name, input) in [
            ("read_files", json!({"files":[]})),
            ("read_files", json!({"files":[{"path":"a","limit":301}]})),
            ("read_files", json!({"files":[{"path":"a","command":"rm"}]})),
            ("file_outline", json!({"path":"a","offset":0})),
            ("git_inspect", json!({"action":"diff"})),
            ("git_inspect", json!({"action":"push"})),
            ("git_inspect", json!({"action":"status","staged":true})),
            ("git_inspect", json!({"action":"history","limit":31})),
            (
                "git_inspect",
                json!({"action":"status","command":"touch x"}),
            ),
        ] {
            assert!(
                tools::validate_data_tool(name, &input).is_err(),
                "{name}: {input}"
            );
        }
        for name in ["read_files", "file_outline", "file_stat", "git_inspect"] {
            assert!(tools::TOOL_NAMES.contains(&name));
            assert!(tools::definitions().iter().any(|d| d.name == name));
            assert!(!tools::is_write_tool(name));
        }
    }

    #[tokio::test]
    async fn file_stat_exact_hash_binary_metadata_and_limit() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("artifact"), b"abc").unwrap();
        let rt = runtime(d.path());
        let res = tools::execute(
            &rt,
            "file_stat",
            &json!({"path":"artifact","sha256":true}),
            &Cancellation::default(),
            &AppConfig::default(),
        )
        .await;
        assert!(!res.is_error, "{}", res.output);
        let value: Value = serde_json::from_str(&res.output).unwrap();
        assert_eq!(value["size_bytes"], 3);
        assert_eq!(
            value["sha256"],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(!res.output.contains("abc\n"));
        let metadata = tools::execute(
            &rt,
            "file_stat",
            &json!({"path":"artifact"}),
            &Cancellation::default(),
            &AppConfig::default(),
        )
        .await;
        assert!(!metadata.is_error && !metadata.output.contains("sha256"));
        fs::File::create(d.path().join("huge"))
            .unwrap()
            .set_len(512 * 1024 * 1024 + 1)
            .unwrap();
        let huge = tools::execute(
            &rt,
            "file_stat",
            &json!({"path":"huge","sha256":true}),
            &Cancellation::default(),
            &AppConfig::default(),
        )
        .await;
        assert!(huge.is_error && huge.output.contains("512 MiB"));
        let mut cfg = AppConfig::default();
        cfg.permissions.deny.push("read_file:artifact".into());
        let denied = tools::execute(
            &rt,
            "file_stat",
            &json!({"path":"artifact","sha256":true}),
            &Cancellation::default(),
            &cfg,
        )
        .await;
        assert!(denied.is_error && !denied.output.contains("ba7816"));
    }

    #[tokio::test]
    async fn regex_actual_dispatch_respects_case_glob_ignores_and_read_denies() {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("main.rs"),
            "fn Alpha() {}\nfn beta() {}\nnot-a-match\n",
        )
        .unwrap();
        fs::write(d.path().join("private.rs"), "fn HIDDEN_SENTINEL() {}\n").unwrap();
        fs::write(d.path().join(".env"), "fn SECRET_SENTINEL() {}\n").unwrap();
        fs::create_dir(d.path().join("target")).unwrap();
        fs::write(
            d.path().join("target/excluded.rs"),
            "fn TARGET_SENTINEL() {}\n",
        )
        .unwrap();
        let rt = runtime(d.path());
        let mut cfg = AppConfig::default();
        cfg.permissions.deny.push("read_file:private.rs".into());
        let input =
            json!({"pattern":"^fn [a-z]+","regex":true,"case_sensitive":false,"glob":"*.rs"});
        let r = tools::execute(&rt, "grep", &input, &Cancellation::default(), &cfg).await;
        assert!(
            !r.is_error
                && r.output.contains("main.rs:1:fn Alpha")
                && r.output.contains("main.rs:2:fn beta"),
            "{}",
            r.output
        );
        assert!(!r.output.contains("SENTINEL"), "{}", r.output);
        let literal = tools::execute(
            &rt,
            "grep",
            &json!({"pattern":"^fn [a-z]+","glob":"*.rs"}),
            &Cancellation::default(),
            &cfg,
        )
        .await;
        assert!(
            !literal.is_error && literal.output.contains("No matches"),
            "{}",
            literal.output
        );
        let invalid = tools::execute(
            &rt,
            "grep",
            &json!({"pattern":"(","regex":true}),
            &Cancellation::default(),
            &cfg,
        )
        .await;
        assert!(invalid.is_error && invalid.output.contains("regex"));
        assert!(tools::validate_data_tool("grep", &json!({"pattern":"x","regex":"true"})).is_err());
    }

    fn git(root: &Path, args: &[&str]) -> String {
        let out = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
    fn fixture(root: &Path) {
        git(root, &["init", "-q"]);
        fs::write(root.join("a file.rs"), "fn original() {}\n").unwrap();
        git(root, &["add", "--", "a file.rs"]);
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "fixture baseline",
            ],
        );
        fs::write(root.join("a file.rs"), "fn changed() {}\n").unwrap();
    }

    #[test]
    fn real_git_fixed_argv_on_owned_fixture_status_summary_diff_and_history() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        fixture(&root);
        for (input, expected) in [
            (json!({"action":"status"}), "a file.rs"),
            (json!({"action":"diff_summary"}), "a file.rs"),
            (json!({"action":"diff","path":"a file.rs"}), "+fn changed"),
            (
                json!({"action":"history","path":"a file.rs"}),
                "fixture baseline",
            ),
        ] {
            let cmd = git_command(&root, &input).unwrap();
            assert_eq!(cmd.program, "/usr/bin/git");
            assert!(cmd.args.contains(&"--literal-pathspecs".into()));
            // The test directly executes reviewed fixed argv on its own temp
            // fixture because nested network namespaces are not available in
            // some CI containers. Production never uses this direct route.
            let argv = cmd.args.iter().map(String::as_str).collect::<Vec<_>>();
            assert!(git(&root, &argv).contains(expected), "{input}");
        }
        assert_eq!(
            fs::read_to_string(root.join("a file.rs")).unwrap(),
            "fn changed() {}\n"
        );
    }

    #[tokio::test]
    async fn git_real_dispatch_sandbox_success_or_explicit_fail_closed() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        fixture(&root);
        let before = fs::read(root.join(".git/index")).unwrap();
        let res = tools::execute(
            &runtime(&root),
            "git_inspect",
            &json!({"action":"diff","path":"a file.rs"}),
            &Cancellation::default(),
            &AppConfig::default(),
        )
        .await;
        if res.is_error {
            assert!(
                !res.output.contains("+fn changed"),
                "Unsandboxed fallback: {}",
                res.output
            );
            eprintln!(
                "Restricted Git sandbox unavailable; fail-closed verified: {}",
                res.output
            );
        } else {
            assert!(res.output.contains("+fn changed"), "{}", res.output);
        }
        assert_eq!(before, fs::read(root.join(".git/index")).unwrap());
        assert_eq!(
            fs::read_to_string(root.join("a file.rs")).unwrap(),
            "fn changed() {}\n"
        );
    }

    #[test]
    fn git_denies_includes_filters_paths_and_non_file_diff() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        fixture(&root);
        assert!(git_command(&root, &json!({"action":"diff","path":"../outside"})).is_err());
        assert!(git_command(&root, &json!({"action":"diff","path":".git/config"})).is_err());
        assert!(git_command(&root, &json!({"action":"diff","path":"missing"})).is_err());
        fs::create_dir(root.join("folder")).unwrap();
        assert!(git_command(&root, &json!({"action":"diff","path":"folder"})).is_err());
        git(
            &root,
            &["config", "filter.example.clean", "touch MADE_BY_FILTER"],
        );
        assert!(git_command(&root, &json!({"action":"status"})).is_err());
        assert!(!root.join("MADE_BY_FILTER").exists());
    }
}
