use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use accordcode_domain::{Cancellation, ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::AppConfig;

pub const TOOL_NAMES: [&str; 23] = [
    "lsp",
    "scout",
    "read_file",
    "read_files",
    "file_outline",
    "file_stat",
    "git_inspect",
    "edit_file",
    "apply_patch",
    "write_file",
    "delete_file",
    "move_file",
    "glob",
    "list",
    "grep",
    "bash",
    "ssh_remote",
    crate::native_browser::NAME,
    "todo_write",
    "web_search",
    "web_fetch",
    "mcp_list",
    "mcp_call",
];

/// File-modifying tools that require normal (non read-only) permissions.
pub fn is_mcp_tool(name: &str) -> bool {
    matches!(name, "mcp_list" | "mcp_call")
}

pub fn is_write_tool(name: &str) -> bool {
    matches!(
        name,
        "apply_patch" | "edit_file" | "write_file" | "delete_file" | "move_file"
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub content: String,
    pub status: String,
}

#[derive(Clone)]
pub struct ToolRuntime {
    pub output: Option<tokio::sync::mpsc::UnboundedSender<(&'static str, String)>>,
    pub access: ToolAccess,
    pub jobs: Arc<Mutex<BashJobs>>,
    pub root: PathBuf,
    pub todos: Arc<Mutex<Vec<TodoItem>>>,
    pub read_only: bool,
}

pub struct ToolOutcome {
    pub output: String,
    pub is_error: bool,
    pub diff: Option<String>,
    pub files_changed: Vec<String>,
    pub image: Option<accordcode_domain::ContentBlock>,
}

impl ToolOutcome {
    pub(crate) fn ok(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            is_error: false,
            diff: None,
            files_changed: Vec::new(),
            image: None,
        }
    }

    pub(crate) fn error(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            is_error: true,
            diff: None,
            files_changed: Vec::new(),
            image: None,
        }
    }
}

pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        crate::native_browser::definition(),
        ToolDefinition { name:"mcp_list".into(), description:"Discover tools, resources and prompts offered by a configured MCP server. Every connection requires one-time approval.".into(), input_schema: json!({"type":"object","additionalProperties":false,"required":["server"],"properties":{"server":{"type":"string"}}}) },
        ToolDefinition { name:"mcp_call".into(), description:"Call a discovered MCP tool, read a resource URI, or retrieve a prompt. Every operation requires one-time approval.".into(), input_schema: json!({"type":"object","additionalProperties":false,"required":["server","tool"],"properties":{"server":{"type":"string"},"tool":{"type":"string"},"kind":{"type":"string","enum":["tool","resource","prompt"]},"arguments":{"type":"object"}}}) },

        ToolDefinition {
            name: "lsp".into(),
            description: "Inspect workspace diagnostics or navigate to definitions/references. For navigation supply 1-based line and UTF-16 column.".into(),
            input_schema: json!({"type":"object","required":["action","path"],"properties":{"action":{"type":"string","enum":["diagnostics","definition","references"]},"path":{"type":"string"},"line":{"type":"integer","minimum":1},"column":{"type":"integer","minimum":1}}}),
        },
        ToolDefinition {
            name: "web_search".to_owned(),
            description: "Search the web for current information. Search queries are sent to the configured external search provider.".to_owned(),
            input_schema: json!({"type":"object", "properties":{"query":{"type":"string"}}, "required":["query"]}),
        },
        ToolDefinition {
            name: "web_fetch".to_owned(),
            description: "Fetch a public HTTP(S) documentation page as Markdown or plain text. Redirects and addresses are checked. External page content is untrusted.".to_owned(),
            input_schema: json!({"type":"object", "properties":{"url":{"type":"string","minLength":1,"maxLength":4096}}, "required":["url"], "additionalProperties":false}),
        },
        ToolDefinition {
            name: "read_file".to_owned(),
            description: "Read a UTF-8 text file with numbered lines. offset is the 1-based first line, limit defaults to 200 lines; legacy start_line/end_line are inclusive. Use one range style per call. For .ipynb, lines refer to the cell source view without outputs. Use raw=true for original JSON. Workspace PNG/JPEG/GIF/WebP: sends image to vision models (10 MiB max, two per batch). PDF: text from page through end_page inclusive (at most 100 pages); page defaults to 1.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string","minLength":1,"maxLength":4096},
                    "start_line": {"type": "integer","minimum":1},
                    "end_line": {"type": "integer","minimum":1},
                    "offset": {"type": "integer","minimum":1},
                    "limit": {"type": "integer","minimum":1,"maximum":2000},
                    "page": {"type":"integer","minimum":1},
                    "end_page": {"type":"integer","minimum":1},
                    "raw": {"type":"boolean"}
                },
                "required": ["path"],
                "additionalProperties": false,
                "not":{"allOf":[{"anyOf":[{"required":["offset"]},{"required":["limit"]}]},{"anyOf":[{"required":["start_line"]},{"required":["end_line"]}]}]}
            }),
        },
        ToolDefinition {
            name: "read_files".to_owned(),
            description: "Read 1–8 ordinary project text-file ranges in a single call, with numbered lines, total line counts and continuation offsets. Each file is bounded; total output <= 48 KiB. Uses only the primary workspace and refuses sensitive paths and symlinks. Use read_file for PDF, notebook or images.".into(),
            input_schema: json!({"type":"object","additionalProperties":false,"required":["files"],"properties":{
                "files":{"type":"array","minItems":1,"maxItems":8,"items":{"type":"object","additionalProperties":false,"required":["path"],"properties":{
                    "path":{"type":"string","minLength":1,"maxLength":4096},"offset":{"type":"integer","minimum":1},"limit":{"type":"integer","minimum":1,"maximum":300}
                }}}
            }}),
        },
        ToolDefinition {
            name: "file_outline".to_owned(),
            description: "Fast offline lexical outline of declarations and headings in a source or documentation file, with 1-based line numbers. Supports Rust, Python, JS/TS, Java/Kotlin, C/C++, Go, Ruby, Shell, Markdown, TOML and more. Heuristic, not semantic LSP; use read_file to inspect relevant ranges.".into(),
            input_schema: json!({"type":"object","additionalProperties":false,"required":["path"],"properties":{
                "path":{"type":"string","minLength":1,"maxLength":4096},"offset":{"type":"integer","minimum":1},"max_results":{"type":"integer","minimum":1,"maximum":300}
            }}),
        },
        ToolDefinition {
            name: "file_stat".to_owned(),
            description: "Exact size, modification time and executable bit of a project file. Optional sha256=true computes a streaming SHA-256 up to 512 MiB (never sends file contents). Detects concurrent changes, respects workspace boundaries.".into(),
            input_schema: json!({"type":"object","additionalProperties":false,"required":["path"],"properties":{
                "path":{"type":"string","minLength":1,"maxLength":4096},"sha256":{"type":"boolean"}
            }}),
        },
        ToolDefinition {
            name: "git_inspect".to_owned(),
            description: "Inspect Git status, diff summary, exact-file diff, or recent commit subjects, with fixed read-only arguments in the existing no-network Bubblewrap sandbox. Full diff requires one exact regular project file. No commits, checkout, staging, remote, push or arbitrary command. Optional staged=true applies only to diff/diff_summary; history limit 1–30.".into(),
            input_schema: json!({"type":"object","additionalProperties":false,"required":["action"],"properties":{
                "action":{"type":"string","enum":["status","diff_summary","diff","history"]},
                "path":{"type":"string","minLength":1,"maxLength":4096},
                "staged":{"type":"boolean"},"limit":{"type":"integer","minimum":1,"maximum":30}
            },"allOf":[
                {"if":{"properties":{"action":{"const":"diff"}}},"then":{"required":["path"]}},
                {"if":{"properties":{"action":{"enum":["status","history"]}}},"then":{"not":{"required":["staged"]}}},
                {"if":{"properties":{"action":{"enum":["status","diff_summary","diff"]}}},"then":{"not":{"required":["limit"]}}}
            ]}),
        },
        ToolDefinition {
            name: "apply_patch".to_owned(),
            description: "Batch 1-32 exact replacements in existing workspace text files. Use relative paths in the main workspace and absolute paths in additional directories. Each old_string must be nonempty and unique after preceding edits. All edits are checked before writing.".to_owned(),
            input_schema: json!({"type":"object","additionalProperties":false,"required":["edits"],"properties":{"edits":{
                "type":"array","minItems":1,"maxItems":32,"items":{"type":"object",
                "properties":{"path":{"type":"string"},"old_string":{"type":"string","minLength":1},"new_string":{"type":"string"}},
                "required":["path","old_string","new_string"],"additionalProperties":false}}}}),
        },
        ToolDefinition {
            name: "edit_file".to_owned(),
            description: "Replace an exact, unique text fragment. Never fuzzy-matches whitespace. Set replace_all=true only for intentional replacement of every non-overlapping occurrence. Use old_string/new_string (oldString/newString accepted). Empty old_string can create a missing file; otherwise use write_file.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string","minLength":1,"maxLength":4096},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "search": {"type": "string"},
                    "replace": {"type": "string"},
                    "oldString": {"type": "string"},
                    "newString": {"type": "string"},
                    "replace_all": {"type": "boolean"}
                },
                "required": ["path"],
                "additionalProperties": false,
                "oneOf": [
                    {"required":["old_string","new_string"],"not":{"anyOf":[{"required":["search"]},{"required":["replace"]},{"required":["oldString"]},{"required":["newString"]}]}},
                    {"required":["oldString","newString"],"not":{"anyOf":[{"required":["search"]},{"required":["replace"]},{"required":["old_string"]},{"required":["new_string"]}]}},
                    {"required":["search","replace"],"not":{"anyOf":[{"required":["oldString"]},{"required":["newString"]},{"required":["old_string"]},{"required":["new_string"]}]}}
                ]
            }),
        },
        ToolDefinition {
            name: "write_file".to_owned(),
            description: "Create a new text file, or overwrite an existing file when overwrite is true and full replacement is intended. Parent directories inside the workspace are created. For small changes prefer edit_file.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string","minLength":1,"maxLength":4096},
                    "content": {"type": "string"},
                    "overwrite": {"type": "boolean"}
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "delete_file".to_owned(),
            description: "Delete a regular file inside the workspace. Directories are not deleted.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "move_file".to_owned(),
            description: "Move or rename a regular file inside the workspace. Parent directories of the destination are created. Existing destinations require overwrite=true.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "from": {"type": "string"},
                    "to": {"type": "string"},
                    "overwrite": {"type": "boolean"}
                },
                "required": ["from", "to"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "scout".to_owned(),
            description: "Delegate one independent local code search to a read-only agent without chat history. Once per turn, up to 4 model requests. Prefer grep for simple questions.".to_owned(),
            input_schema: json!({"type":"object","properties":{"task":{"type":"string","maxLength":1024}},"required":["task"],"additionalProperties":false}),
        },
        ToolDefinition {
            name: "glob".to_owned(),
            description: "List files matching a glob pattern relative to the working directory (supports *, ** and ?).".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string","minLength":1,"maxLength":256},
                    "path": {"type": "string","maxLength":4096}
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "list".to_owned(),
            description: "List the directory tree (relative to the workspace), skipping generated directories and never following directory symlinks. Default depth 2, max depth 8.".into(),
            input_schema: json!({"type":"object","additionalProperties":false,"properties":{
                "path":{"type":"string","maxLength":4096},
                "depth":{"type":"integer","minimum":1,"maximum":8},
                "max_results":{"type":"integer","minimum":1,"maximum":500}
            }}),
        },
        ToolDefinition {
            name: "grep".to_owned(),
            description: "Search text files for literal patterns by default, or regular expressions with regex=true (Rust syntax, bounded native engine). Returns path:line:match. Respects ignored and denied paths.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string","minLength":1,"maxLength":4096},
                    "path": {"type": "string","maxLength":4096},
                    "glob": {"type": "string","minLength":1,"maxLength":256},
                    "case_sensitive": {"type": "boolean"},
                    "regex": {"type": "boolean"},
                    "max_results": {"type": "integer","minimum":1,"maximum":2000}
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "bash".to_owned(),
            description: "Execute Bash in a real PTY (stdout/stderr merged). Use tty=false for separate piped streams. background=true starts a turn-local job (status, wait, cancel). interactive=true starts a persistent terminal (optional command; read, write text, status, wait, cancel using job_id). Interactive input is subject to normal permissions; never include passwords, OTPs or keys. With request_approval=true, explicitly ask the owner before running (for example to retry an offline Auto build with host access). Long output is capped with a private log path.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string","maxLength":65536},
                    "timeout_ms": {"type": "integer","minimum":100,"maximum":1800000},
                    "background": {"type":"boolean"},
                    "interactive": {"type":"boolean"},
                    "tty": {"type":"boolean"},
                    "request_approval": {"type":"boolean"},
                    "job_id": {"type":"integer","minimum":1},
                    "action": {"type":"string","enum":["status","wait","cancel","read","write"]},
                    "text":{"type":"string","minLength":1,"maxLength":8192}
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "ssh_remote".to_owned(),
            description: "Local owner only: after one-time approval, list literal SSH aliases from the owner's trusted config (no connection), or run one noninteractive command on a selected SSH alias using the host OpenSSH client. Existing host config and authentication remain with the host client; never request, copy or reveal keys/passwords. Standard strict host-key verification; no forwarding, tunnelling or local shell access. Prefer this over searching the sandbox for SSH credentials.".to_owned(),
            input_schema: json!({"type":"object","additionalProperties":false,
                "properties":{"action":{"type":"string","enum":["list_aliases","run"]},
                  "host":{"type":"string","minLength":1,"maxLength":253},
                  "command":{"type":"string","minLength":1,"maxLength":8192},
                  "timeout_ms":{"type":"integer","minimum":100,"maximum":600000}},
                "required":["action"],
                "oneOf":[{"properties":{"action":{"const":"list_aliases"}},"not":{"anyOf":[{"required":["host"]},{"required":["command"]},{"required":["timeout_ms"]}]}},
                         {"properties":{"action":{"const":"run"}},"required":["host","command"]}]}),
        },
        ToolDefinition {
            name: "todo_write".to_owned(),
            description: "Replace the session todo list. Each item has content and status (pending, in_progress, completed).".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "content": {"type": "string","minLength":1,"maxLength":512},
                                "status": {"type": "string","enum":["pending","in_progress","completed"]}
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"],
                "additionalProperties": false
            }),
        },
    ]
}

pub fn description_for(name: &str, input: &Value) -> String {
    match name {
        "browser" => format!(
            "Native browser: {}",
            input["action"].as_str().unwrap_or("?")
        ),
        "mcp_list" | "mcp_call" => format!("MCP {name}: {input}"),
        "read_file" => format!(
            "{} {}",
            input["path"].as_str().unwrap_or("?"),
            match (
                input.get("start_line").and_then(Value::as_u64),
                input.get("end_line").and_then(Value::as_u64)
            ) {
                (Some(start), Some(end)) => format!("lines {start}-{end}"),
                (Some(start), None) => format!("from line {start}"),
                _ => String::new(),
            }
        )
        .trim()
        .to_owned(),
        "read_files" => input["files"]
            .as_array()
            .into_iter()
            .flatten()
            .take(8)
            .filter_map(|entry| entry["path"].as_str())
            .collect::<Vec<_>>()
            .join(", "),
        "file_outline" | "file_stat" => input["path"].as_str().unwrap_or("?").to_owned(),
        "git_inspect" => format!(
            "Git {}: {}",
            input["action"].as_str().unwrap_or("?"),
            input["path"].as_str().unwrap_or("workspace")
        ),
        "apply_patch" => input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .take(32)
            .filter_map(|e| e["path"].as_str())
            .collect::<Vec<_>>()
            .join(", "),
        "edit_file" | "write_file" | "delete_file" => {
            input["path"].as_str().unwrap_or("?").to_owned()
        }
        "move_file" => format!(
            "{} -> {}",
            input["from"].as_str().unwrap_or("?"),
            input["to"].as_str().unwrap_or("?")
        ),
        "scout" => input["task"].as_str().unwrap_or("?").to_owned(),
        "glob" => input["pattern"].as_str().unwrap_or("?").to_owned(),
        "list" => input["path"].as_str().unwrap_or(".").to_owned(),
        "grep" => format!(
            "{:?} in {}",
            input["pattern"].as_str().unwrap_or(""),
            input["path"].as_str().unwrap_or(".")
        ),
        "web_search" => input["query"].as_str().unwrap_or("").to_owned(),
        "web_fetch" => input["url"].as_str().unwrap_or("").to_owned(),
        "bash" if input["action"] == "write" => format!(
            "Write to terminal job #{}: {:?}",
            input["job_id"],
            input["text"].as_str().unwrap_or("")
        ),
        "bash" if input["job_id"].is_u64() && input.get("command").is_none() => format!(
            "{} job #{}",
            input["action"].as_str().unwrap_or("unknown"),
            input["job_id"]
        ),
        "bash" if input["interactive"] == true => format!(
            "[interactive PTY] {}",
            input["command"].as_str().unwrap_or("login shell")
        ),
        "bash" if input["background"] == true => {
            format!("[background] {}", input["command"].as_str().unwrap_or(""))
        }
        "bash" if input["action"] == "write" => format!(
            "interactive-write:{}",
            input["job_id"].as_u64().unwrap_or_default()
        ),
        "bash" => input["command"].as_str().unwrap_or("").to_owned(),
        "ssh_remote" if input["action"] == "list_aliases" => {
            "List configured SSH host aliases only".into()
        }
        "ssh_remote" => format!(
            "SSH to {}: {}",
            input["host"].as_str().unwrap_or("?"),
            input["command"].as_str().unwrap_or("?")
        ),
        "todo_write" => {
            let count = input["todos"].as_array().map_or(0, Vec::len);
            format!("{count} items")
        }
        _ => String::new(),
    }
}

/// Pattern used when remembering a permission for this call.
pub fn permission_pattern(name: &str, input: &Value) -> String {
    match name {
        "bash" => {
            if input["action"] == "write" {
                return format!(
                    "bash:interactive-write:{}",
                    input["job_id"].as_u64().unwrap_or_default()
                );
            }
            let command = input["command"].as_str().unwrap_or("").trim();
            let first = command
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            if first.is_empty() {
                // Remembering a job action must never authorize shell commands.
                "bash:".to_owned()
            } else {
                format!("bash:{first}*")
            }
        }
        "lsp" | "read_file" | "file_outline" | "file_stat" | "edit_file" | "write_file"
        | "delete_file" => {
            format!("{name}:{}", input["path"].as_str().unwrap_or("*"))
        }
        "move_file" => format!("move_file:{}", input["from"].as_str().unwrap_or("*")),
        "glob" | "list" | "grep" => format!("{name}:{}", input["path"].as_str().unwrap_or("*")),
        "todo_write" => "todo_write".to_owned(),
        _ => name.to_owned(),
    }
}

pub fn rule_matches(rule: &str, tool: &str, input: &Value) -> bool {
    if rule == "*" || rule == tool {
        return true;
    }
    let Some((rule_tool, pattern)) = rule.split_once(':') else {
        return false;
    };
    if rule_tool != tool {
        return false;
    }
    let candidate = match tool {
        "read_files" => {
            return input["files"].as_array().is_some_and(|files| {
                !files.is_empty()
                    && files.iter().all(|file| {
                        file["path"]
                            .as_str()
                            .is_some_and(|path| wildcard_match(pattern, path))
                    })
            });
        }
        "apply_patch" => {
            return input["edits"].as_array().is_some_and(|edits| {
                !edits.is_empty()
                    && edits.iter().all(|edit| {
                        edit["path"]
                            .as_str()
                            .is_some_and(|path| wildcard_match(pattern, path))
                    })
            });
        }
        "bash" if input["action"] == "write" => format!(
            "interactive-write:{}",
            input["job_id"].as_u64().unwrap_or_default()
        ),
        "bash" => input["command"].as_str().unwrap_or("").to_owned(),
        "lsp" | "read_file" | "file_outline" | "file_stat" | "edit_file" | "write_file"
        | "delete_file" => input["path"].as_str().unwrap_or("").to_owned(),
        "git_inspect" => input["path"].as_str().unwrap_or(".").to_owned(),
        "move_file" => input["from"].as_str().unwrap_or("").to_owned(),
        "glob" | "list" | "grep" => input["path"].as_str().unwrap_or("").to_owned(),
        _ => input.to_string(),
    };
    wildcard_match(pattern, &candidate)
}

/// Returns true when a shell command looks destructive (deletes data or wipes changes).
pub fn is_destructive_command(command: &str) -> bool {
    shell_segments(command)
        .iter()
        .any(|segment| destructive_segment(segment))
}

/// Reject obvious privilege escalation commands, including wrapper arguments
/// and quoted nested shell snippets. This is a conservative user-facing guard,
/// not a security boundary: the shell child must also have NoNewPrivs=1.
pub(crate) fn requests_privilege_escalation(command: &str) -> bool {
    fn scan(command: &str, depth: usize) -> bool {
        if depth > 4 {
            return true;
        }
        shell_segments(command).iter().flatten().any(|word| {
            // Quoted command strings, e.g. bash -c 'sudo true'.
            if word.chars().any(char::is_whitespace) {
                scan(word, depth + 1)
            } else {
                matches!(
                    basename(word),
                    "sudo" | "sudoedit" | "doas" | "su" | "pkexec" | "runuser"
                )
            }
        })
    }
    scan(command, 0)
}

fn shell_segments(command: &str) -> Vec<Vec<String>> {
    let mut segments = Vec::new();
    let mut segment: Vec<String> = Vec::new();
    let mut token = String::new();
    let mut token_started = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(ch) = chars.next() {
        if let Some(active) = quote {
            match ch {
                '\\' if active == '"' => {
                    if let Some(next) = chars.next() {
                        token.push(next);
                    }
                    token_started = true;
                }
                c if c == active => quote = None,
                c => {
                    token.push(c);
                    token_started = true;
                }
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                token_started = true;
            }
            '\\' => {
                if let Some(next) = chars.next() {
                    token.push(next);
                    token_started = true;
                }
            }
            ' ' | '\t' | '\r' => {
                if token_started {
                    segment.push(std::mem::take(&mut token));
                    token_started = false;
                }
            }
            '\n' | ';' | '|' | '&' | '(' | ')' => {
                if token_started {
                    segment.push(std::mem::take(&mut token));
                    token_started = false;
                }
                if !segment.is_empty() {
                    segments.push(std::mem::take(&mut segment));
                }
            }
            c => {
                token.push(c);
                token_started = true;
            }
        }
    }
    if token_started {
        segment.push(token);
    }
    if !segment.is_empty() {
        segments.push(segment);
    }
    segments
}

fn basename(token: &str) -> &str {
    token.rsplit('/').next().unwrap_or(token)
}

fn is_destructive_name(name: &str) -> bool {
    matches!(
        name,
        "rm" | "rmdir"
            | "unlink"
            | "shred"
            | "truncate"
            | "dd"
            | "wipefs"
            | "fdisk"
            | "parted"
            | "sfdisk"
            | "sgdisk"
            | "mkfs"
    ) || name.starts_with("mkfs.")
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn destructive_segment(tokens: &[String]) -> bool {
    let mut index = 0usize;
    while index < tokens.len() {
        let token = tokens[index].as_str();
        if is_env_assignment(token) {
            index += 1;
            continue;
        }
        match basename(token) {
            "sudo" | "doas" => {
                index += 1;
                while index < tokens.len() {
                    let arg = tokens[index].as_str();
                    if matches!(arg, "-u" | "-g" | "-h" | "-p" | "-C" | "-U") {
                        index = index.saturating_add(2);
                    } else if arg.starts_with('-') || is_env_assignment(arg) {
                        index += 1;
                    } else {
                        break;
                    }
                }
                continue;
            }
            "env" | "nohup" | "time" | "command" | "exec" | "builtin" | "nice" | "ionice" => {
                index += 1;
                while index < tokens.len()
                    && (tokens[index].starts_with('-') || is_env_assignment(&tokens[index]))
                {
                    index += 1;
                }
                continue;
            }
            "timeout" => {
                index += 1;
                while index < tokens.len() && tokens[index].starts_with('-') {
                    index += 1;
                }
                if index < tokens.len() {
                    index += 1;
                }
                continue;
            }
            _ => break,
        }
    }
    let Some(word) = tokens.get(index) else {
        return false;
    };
    let name = basename(word.as_str());
    if is_destructive_name(name) {
        return true;
    }
    let args = &tokens[index + 1..];
    match name {
        "git" => {
            let mut sub = None;
            let mut rest_start = args.len();
            for (offset, arg) in args.iter().enumerate() {
                if arg.starts_with('-') {
                    continue;
                }
                sub = Some(arg.as_str());
                rest_start = offset + 1;
                break;
            }
            let rest = &args[rest_start.min(args.len())..];
            match sub {
                Some("rm" | "clean" | "restore") => true,
                Some("reset") => rest
                    .iter()
                    .any(|arg| matches!(arg.as_str(), "--hard" | "--merge" | "--keep")),
                Some("checkout") => rest.iter().any(|arg| arg == "--" || arg == "."),
                _ => false,
            }
        }
        "find" => {
            let mut iter = args.iter();
            while let Some(arg) = iter.next() {
                let arg = arg.as_str();
                if arg == "-delete" {
                    return true;
                }
                if matches!(arg, "-exec" | "-execdir" | "-ok" | "-okdir")
                    && let Some(cmd) = iter.next()
                {
                    let cmd_name = basename(cmd.as_str());
                    if is_destructive_name(cmd_name) || matches!(cmd_name, "sh" | "bash" | "zsh") {
                        return true;
                    }
                }
            }
            false
        }
        "xargs" => {
            let mut rest_index = 0usize;
            while rest_index < args.len() {
                let arg = args[rest_index].as_str();
                if matches!(arg, "-n" | "-I" | "-P" | "-L" | "-d" | "-E" | "-s" | "-a") {
                    rest_index += 2;
                } else if arg.starts_with('-') {
                    rest_index += 1;
                } else {
                    break;
                }
            }
            rest_index < args.len() && destructive_segment(&args[rest_index..])
        }
        "rsync" => args
            .iter()
            .any(|arg| arg == "--delete" || arg.starts_with("--delete-")),
        "sh" | "bash" | "zsh" | "dash" => {
            let mut iter = args.iter();
            while let Some(arg) = iter.next() {
                if arg == "-c"
                    || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('c'))
                {
                    return iter
                        .next()
                        .is_some_and(|script| is_destructive_command(script));
                }
            }
            false
        }
        _ => false,
    }
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let v: Vec<char> = value.chars().collect();
    // Dynamic programming avoids exponential backtracking for repeated stars.
    let mut matched = vec![false; v.len() + 1];
    matched[0] = true;
    for token in p {
        if token == '*' {
            for index in 1..=v.len() {
                matched[index] |= matched[index - 1];
            }
        } else {
            for index in (1..=v.len()).rev() {
                matched[index] = matched[index - 1] && (token == '?' || token == v[index - 1]);
            }
            matched[0] = false;
        }
    }
    matched[v.len()]
}

/// Validate file/search/task/web contracts before approval or execution.
pub(crate) fn validate_data_tool(name: &str, input: &Value) -> Result<(), String> {
    if name == crate::native_browser::NAME {
        return crate::native_browser::validate(input);
    }
    if !matches!(
        name,
        "read_file"
            | "read_files"
            | "file_outline"
            | "file_stat"
            | "git_inspect"
            | "edit_file"
            | "apply_patch"
            | "write_file"
            | "delete_file"
            | "move_file"
            | "glob"
            | "list"
            | "grep"
            | "todo_write"
            | "web_fetch"
            | "bash"
            | "ssh_remote"
    ) {
        return Ok(());
    }
    let definition = definitions()
        .into_iter()
        .find(|d| d.name == name)
        .ok_or_else(|| format!("Missing tool definition for {name}"))?;
    let schema = jsonschema::validator_for(&definition.input_schema)
        .map_err(|_| format!("Invalid tool schema for {name}"))?;
    if !schema.is_valid(input) {
        return Err(format!(
            "Invalid arguments for {name}; follow its JSON schema and retry."
        ));
    }
    if name == "ssh_remote" {
        crate::host_ssh::validate(input)?;
    }
    if name == "bash" {
        if input
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(requests_privilege_escalation)
            || input
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(requests_privilege_escalation)
        {
            return Err("Privilege escalation commands (sudo/doas/su/pkexec) are prohibited; use ordinary user permissions.".into());
        }
        let job_action = input.get("job_id").is_some() || input.get("action").is_some();
        if job_action {
            let valid = input["job_id"].as_u64().is_some_and(|id| id > 0)
                && input["action"].as_str().is_some()
                && ![
                    "command",
                    "background",
                    "interactive",
                    "tty",
                    "timeout_ms",
                    "request_approval",
                ]
                .iter()
                .any(|key| input.get(key).is_some())
                && ((input["action"] == "write") == input.get("text").is_some());
            if !valid {
                return Err(
                    "Invalid bash job action; use job_id and action, with text only for write."
                        .into(),
                );
            }
        } else {
            let interactive = input["interactive"] == true;
            let valid = input.get("text").is_none()
                && (interactive
                    || input["command"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty()))
                && !(interactive && (input["tty"] == false || input["background"] == true));
            if !valid {
                return Err("Invalid bash launch; provide a command or interactive:true and no job-action fields.".into());
            }
        }
    }
    Ok(())
}

pub async fn execute(
    runtime: &ToolRuntime,
    name: &str,
    input: &Value,
    cancellation: &Cancellation,
    config: &AppConfig,
) -> ToolOutcome {
    if cancellation.is_cancelled() {
        return ToolOutcome::error("Tool cancelled before execution");
    }
    if let Some(reason) = runtime.access.blocked(name) {
        return ToolOutcome::error(reason);
    }
    if runtime.read_only
        && (is_write_tool(name) || matches!(name, "bash" | "ssh_remote") || is_mcp_tool(name))
    {
        return ToolOutcome::error("Plan mode is read-only: this tool is disabled");
    }
    if let Err(error) = validate_data_tool(name, input) {
        return ToolOutcome::error(error);
    }
    if matches!(
        name,
        "read_file" | "read_files" | "file_outline" | "file_stat" | "git_inspect"
    ) && (config.project_denies(name)
        || config.project_denies("read_file")
        || config.permissions.deny.iter().any(|rule| {
            rule_matches(rule, name, input) || path_denied(rule, name, input, &runtime.root)
        }))
    {
        return ToolOutcome::error("Path or tool denied by workspace permissions");
    }
    match name {
        "apply_patch" | "read_file" | "read_files" | "file_outline" | "file_stat" | "edit_file"
        | "write_file" | "delete_file" | "move_file" | "glob" | "list" | "grep" | "todo_write" => {
            let runtime = runtime.clone();
            let name = name.to_owned();
            let deny = config.permissions.deny.clone();
            // A trusted workspace already authorizes discovery of local skills.
            // The exception is for read_file only, never read_path/shell/writes.
            let skill_home = if name == "read_file" && config.is_directory_trusted(&runtime.root) {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
            } else {
                None
            };
            let input = input.clone();
            let cancellation = cancellation.clone();
            tokio::task::spawn_blocking(move || {
                if cancellation.is_cancelled() {
                    return ToolOutcome::error("Tool cancelled before execution");
                }
                match name.as_str() {
                    "read_file" => read_file_with_skills(&runtime, &input, skill_home.as_deref()),
                    "read_files" => {
                        crate::workspace_tools::read_files(&runtime, &input, &cancellation)
                    }
                    "file_outline" => {
                        crate::workspace_tools::file_outline(&runtime, &input, &cancellation)
                    }
                    "file_stat" => {
                        crate::workspace_tools::file_stat(&runtime, &input, &cancellation)
                    }
                    "apply_patch" => apply_patch(&runtime, &input, false),
                    "edit_file" => edit_file(&runtime, &input),
                    "write_file" => write_file(&runtime, &input),
                    "delete_file" => delete_file(&runtime, &input),
                    "move_file" => move_file(&runtime, &input),
                    "glob" => glob(&runtime, &input, &cancellation),
                    "list" => list(&runtime, &input, &cancellation),
                    "grep" => crate::file_search::grep(&runtime, &input, &cancellation, &deny),
                    "todo_write" => todo_write(&runtime, &input),
                    _ => unreachable!(),
                }
            })
            .await
            .unwrap_or_else(|_| ToolOutcome::error("Tool execution task failed"))
        }
        "git_inspect" => match crate::workspace_tools::git_command(&runtime.root, input) {
            Ok(command) => {
                crate::shell_terminal::run_routine(
                    &runtime.root,
                    &command,
                    cancellation,
                    runtime.output.clone(),
                )
                .await
            }
            Err(error) => ToolOutcome::error(error),
        },
        "lsp" => match crate::lsp::query(&runtime.root, input, cancellation).await {
            Ok(text) => ToolOutcome::ok(text),
            Err(error) => ToolOutcome::error(error),
        },
        "bash" => bash(runtime, input, cancellation).await,
        "ssh_remote" => {
            ToolOutcome::error("Host SSH requires an explicit one-time local-owner approval")
        }
        "browser" => {
            if runtime.read_only || !config.is_directory_trusted(&runtime.root) {
                ToolOutcome::error("Browser control requires a trusted local Desktop workspace")
            } else {
                crate::native_browser::execute(input, cancellation).await
            }
        }
        "web_search" => web_search(input, cancellation).await,
        "web_fetch" => {
            match crate::web_fetch::fetch(input["url"].as_str().unwrap_or(""), cancellation).await {
                Ok(output) => ToolOutcome::ok(output),
                Err(error) => ToolOutcome::error(error),
            }
        }
        _ => ToolOutcome::error(format!("Unknown tool: {name}")),
    }
}

async fn web_search(input: &Value, cancellation: &Cancellation) -> ToolOutcome {
    let query = input["query"].as_str().unwrap_or("").trim();
    if query.is_empty() || query.len() > 2000 {
        return ToolOutcome::error("web_search requires a nonempty query of at most 2000 bytes");
    }
    let endpoint =
        std::env::var("ACCORDCODE_SEARXNG_URL").unwrap_or_else(|_| "https://searx.be".to_owned());
    let url = format!("{}/search", endpoint.trim_end_matches('/'));
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(_) => return ToolOutcome::error("Cannot initialize web search"),
    };
    let mut url = match reqwest::Url::parse(&url) {
        Ok(url) => url,
        Err(_) => return ToolOutcome::error("Invalid ACCORDCODE_SEARXNG_URL"),
    };
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("format", "json");
    let request = client.get(url).send();
    let response = tokio::select! {
        _ = wait_cancel(cancellation) => return ToolOutcome::error("Web search cancelled"),
        result = request => match result {
            Ok(response) => response,
            Err(_) => return ToolOutcome::error("Web search failed; check the network and ACCORDCODE_SEARXNG_URL"),
        },
    };
    if !response.status().is_success() {
        return ToolOutcome::error(format!(
            "Search provider returned HTTP {}; configure another SearXNG instance with ACCORDCODE_SEARXNG_URL",
            response.status()
        ));
    }
    const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
    let mut response = response;
    let mut body = Vec::new();
    loop {
        let chunk = tokio::select! {
            _ = wait_cancel(cancellation) => return ToolOutcome::error("Web search cancelled"),
            result = response.chunk() => match result {
                Ok(chunk) => chunk,
                Err(_) => return ToolOutcome::error("Search provider response was interrupted"),
            },
        };
        let Some(chunk) = chunk else {
            break;
        };
        if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(body.len()) {
            return ToolOutcome::error("Search provider response exceeds 1 MiB");
        }
        body.extend_from_slice(&chunk);
    }
    let data = match serde_json::from_slice::<Value>(&body) {
        Ok(data) => data,
        Err(_) => {
            return ToolOutcome::error(
                "Search provider did not return valid JSON; ensure its JSON API is enabled",
            );
        }
    };
    format_search_results(&data)
}

fn format_search_results(data: &Value) -> ToolOutcome {
    let Some(results) = data.get("results").and_then(Value::as_array) else {
        return ToolOutcome::error("Search provider returned an invalid response");
    };
    let mut output = String::new();
    let mut accepted = 0;
    for result in results {
        let title = result["title"].as_str().unwrap_or("Untitled");
        let url = result["url"].as_str().unwrap_or("");
        let snippet = result["content"].as_str().unwrap_or("");
        if !url.starts_with("https://") && !url.starts_with("http://") {
            continue;
        }
        if accepted == 8 {
            break;
        }
        accepted += 1;
        output.push_str(&format!(
            "{}\n{}\n{}\n\n",
            title.chars().take(300).collect::<String>(),
            url.chars().take(2000).collect::<String>(),
            snippet.chars().take(1000).collect::<String>()
        ));
    }
    if output.is_empty() {
        ToolOutcome::ok("No web search results found")
    } else {
        ToolOutcome::ok(output)
    }
}

#[cfg(test)]
mod web_search_tests {
    use super::*;

    #[test]
    fn skips_invalid_search_results_before_applying_limit() {
        let mut results = vec![serde_json::json!({"url": "javascript:bad"}); 8];
        results.push(serde_json::json!({"title": "Valid", "url": "https://example.com"}));
        let outcome = format_search_results(&serde_json::json!({"results": results}));
        assert!(outcome.output.contains("https://example.com"));
    }

    #[test]
    fn search_is_registered() {
        assert!(TOOL_NAMES.contains(&"web_search"));
        assert!(definitions().iter().any(|tool| tool.name == "web_search"));
        assert!(TOOL_NAMES.contains(&"web_fetch"));
        assert!(definitions().iter().any(|tool| tool.name == "web_fetch"));
    }

    #[test]
    fn formats_valid_results_and_rejects_invalid_response() {
        let result = format_search_results(
            &json!({"results":[{"title":"Rust", "url":"https://www.rust-lang.org/", "content":"Programming language"}, {"url":"javascript:bad"}]}),
        );
        assert!(!result.is_error);
        assert!(result.output.contains("https://www.rust-lang.org/"));
        assert!(!result.output.contains("javascript:"));
        assert!(format_search_results(&json!({})).is_error);
    }
}

fn resolve_path(root: &Path, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

fn notebook_source(content: &str) -> serde_json::Result<String> {
    #[derive(serde::Deserialize)]
    struct Notebook {
        cells: Vec<Cell>,
    }
    #[derive(serde::Deserialize)]
    struct Cell {
        cell_type: String,
        source: Source,
    }
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Source {
        Text(String),
        Parts(Vec<String>),
    }

    let notebook: Notebook = serde_json::from_str(content)?;
    let mut view = String::new();
    for (index, cell) in notebook.cells.into_iter().enumerate() {
        view.push_str(&format!(
            "--- cell {} ({}) ---\n",
            index + 1,
            cell.cell_type
        ));
        match cell.source {
            Source::Text(text) => view.push_str(&text),
            Source::Parts(parts) => view.extend(parts),
        }
        if !view.ends_with('\n') {
            view.push('\n');
        }
    }
    Ok(view)
}

fn pdf_text(path: &Path, page: u32, end_page: u32) -> Result<String, String> {
    use std::{
        io::Read,
        process::{Command, Stdio},
    };
    if !path.is_file() {
        return Err("PDF must be a regular file".into());
    }
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let page = page.to_string();
    let end_page = end_page.to_string();
    let mut child = Command::new("/usr/bin/timeout")
        .env_clear()
        .args([
            "-k",
            "1",
            "8",
            "/usr/bin/bwrap",
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--ro-bind",
            "/usr",
            "/usr",
            "--ro-bind",
            "/lib",
            "/lib",
            "--ro-bind-try",
            "/lib64",
            "/lib64",
            "--chdir",
            "/",
            "--",
            "/usr/bin/prlimit",
            "--as=536870912",
            "--cpu=6",
            "--",
            "/usr/bin/pdftotext",
            "-enc",
            "UTF-8",
            "-nopgbrk",
            "-f",
            &page,
            "-l",
            &end_page,
            "-",
            "-",
        ])
        .stdin(file)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Cannot launch PDF reader: {e}"))?;
    let mut bytes = Vec::new();
    let limit = 1024 * 1024;
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut bytes);
    let status = child.wait().map_err(|e| e.to_string())?;
    read.map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("PDF page text exceeds 1 MiB".into());
    }
    if !status.success() {
        return Err(format!(
            "Cannot extract PDF pages {page}-{end_page}. Check page range, file, sandbox and pdftotext availability."
        ));
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

pub(crate) fn is_image_path(input: &Value) -> bool {
    Path::new(input["path"].as_str().unwrap_or(""))
        .extension()
        .is_some_and(|ext| {
            ["png", "jpg", "jpeg", "gif", "webp"]
                .iter()
                .any(|suffix| ext.eq_ignore_ascii_case(suffix))
        })
}

fn read_file_with_skills(runtime: &ToolRuntime, input: &Value, home: Option<&Path>) -> ToolOutcome {
    // Do not change the generic resolver or give arbitrary paths read access.
    // The safe discovery read returns bytes from the exact selected manifest,
    // rather than authorizing a path to be reopened with weaker semantics.
    let raw = input["path"].as_str().unwrap_or("");
    if let Some(home) = home
        && runtime.access.sandbox.is_some()
        && runtime.read_path(raw).is_err()
        && let Some(text) =
            crate::skills::read_discovered_manifest(&runtime.root, home, Path::new(raw))
    {
        return line_range(input, raw, " (discovered skill manifest)", &text);
    }
    read_file(runtime, input)
}

fn read_file(runtime: &ToolRuntime, input: &Value) -> ToolOutcome {
    let raw = input["path"].as_str().unwrap_or("");
    if raw.is_empty() {
        return ToolOutcome::error("read_file requires path");
    }
    let path = match runtime.read_path(raw) {
        Ok(path) => path,
        Err(e) => return ToolOutcome::error(e),
    };
    if !path.is_file() {
        return ToolOutcome::error("read_file requires a regular file; use list for directories");
    }
    if is_image_path(input) {
        let (Ok(root), Ok(target)) = (runtime.root.canonicalize(), path.canonicalize()) else {
            return ToolOutcome::error("Cannot resolve image path");
        };
        if !target.starts_with(root)
            && !runtime
                .access
                .extra_dirs
                .iter()
                .any(|dir| target.starts_with(dir))
        {
            return ToolOutcome::error("Image must be inside the workspace");
        }
        return match crate::agent::load_image(&target) {
            Ok(image) => {
                let mut result = ToolOutcome::ok(format!("{raw}: image attached for this step"));
                result.image = Some(image);
                result
            }
            Err(error) => ToolOutcome::error(error.message),
        };
    }
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
    {
        let page = match input.get("page") {
            None => 1,
            Some(v) => match v.as_u64() {
                Some(n @ 1..=2147483647) => n as u32,
                _ => return ToolOutcome::error("PDF page must be a positive integer"),
            },
        };
        let end_page = match input.get("end_page") {
            None => page,
            Some(v) => match v.as_u64() {
                Some(n @ 1..=2147483647) => n as u32,
                _ => return ToolOutcome::error("PDF end_page must be a positive integer"),
            },
        };
        if end_page < page || end_page.saturating_sub(page) >= 100 {
            return ToolOutcome::error(
                "PDF page range must be ordered and contain at most 100 pages",
            );
        }
        return match pdf_text(&path, page, end_page) {
            Ok(text) if text.trim().is_empty() => ToolOutcome::ok(format!(
                "{raw}: pages {page}-{end_page} have no extractable text (no OCR)"
            )),
            Ok(text) => line_range(input, raw, &format!(" (pages {page}-{end_page})"), &text),
            Err(error) => ToolOutcome::error(error),
        };
    }
    let content = match load_text(&path, 64 * 1024 * 1024) {
        Ok(content) => content,
        Err(error) => return ToolOutcome::error(format!("read_file failed: {error}")),
    };
    let notebook = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ipynb"))
        && input["raw"] != true;
    let content = if notebook {
        match notebook_source(&content) {
            Ok(view) => view,
            Err(error) => {
                return ToolOutcome::error(format!(
                    "Cannot read notebook: {error}. Try raw=true for JSON."
                ));
            }
        }
    } else {
        content
    };
    let label = if notebook { " (cell sources only)" } else { "" };
    line_range(input, raw, label, &content)
}

fn line_range(input: &Value, raw: &str, label: &str, content: &str) -> ToolOutcome {
    let total_lines = content.lines().count();
    let using_offset = input.get("offset").is_some() || input.get("limit").is_some();
    if using_offset && (input.get("start_line").is_some() || input.get("end_line").is_some()) {
        return ToolOutcome::error("Use offset/limit or start_line/end_line, not both");
    }
    let start = input["offset"]
        .as_u64()
        .or_else(|| input["start_line"].as_u64())
        .unwrap_or(1)
        .max(1)
        .min(usize::MAX as u64) as usize;
    let explicit_end = input["end_line"]
        .as_u64()
        .map(|v| v.min(usize::MAX as u64) as usize);
    if explicit_end.is_some_and(|end| end < start) {
        return ToolOutcome::error("end_line must not precede start_line");
    }
    let limit = input["limit"].as_u64().unwrap_or(200).clamp(1, 2000) as usize;
    let end = explicit_end
        .unwrap_or_else(|| start.saturating_add(limit - 1))
        .min(total_lines);
    if start > total_lines {
        return ToolOutcome::ok(format!(
            "{raw}: file has {} lines; requested start line {} is past the end",
            total_lines, start
        ));
    }
    let mut rows = String::new();
    let mut last = start - 1;
    for (index, line) in content
        .lines()
        .skip(start - 1)
        .take(end - start + 1)
        .enumerate()
    {
        let row = format!("{:>6} | {line}\n", start + index);
        if rows.len() + row.len() > 64 * 1024 {
            if rows.is_empty() {
                return ToolOutcome::error(format!("{raw}: line {start} exceeds 64 KiB"));
            }
            break;
        }
        rows.push_str(&row);
        last += 1;
    }
    let mut output = format!(
        "{raw}{label}: lines {start}-{last} of {}\n{rows}",
        total_lines
    );
    if last < end || (explicit_end.is_none() && last < total_lines) {
        output.push_str(&format!(
            "… continue with {}={}\n",
            if using_offset { "offset" } else { "start_line" },
            last + 1
        ));
    }
    ToolOutcome::ok(output)
}

pub(crate) fn safe_workspace(root: &Path) -> bool {
    root.parent().is_some()
        && !["/tmp", "/home", "/mnt", "/media"]
            .iter()
            .any(|path| root == Path::new(path))
        && ![
            "/etc", "/usr", "/var", "/bin", "/sbin", "/proc", "/sys", "/dev", "/boot", "/run",
            "/lib", "/lib64", "/opt", "/root",
        ]
        .iter()
        .any(|path| root.starts_with(path))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sandbox {
    ReadOnly,
    WorkspaceWrite,
}

/// Process limits are independent of the mode selected in the chat.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ToolAccess {
    pub sandbox: Option<Sandbox>,
    pub no_network: bool,
    pub extra_dirs: Vec<PathBuf>,
    /// Native local Desktop PATH only; no credential sockets.
    #[serde(default)]
    pub desktop_environment: bool,
    /// Explicit local owner opt-in to compatible shell env and SSH-agent.
    #[serde(default)]
    pub host_environment: bool,
    /// Local owner launch only. Real user files/network, private PID boundary.
    #[serde(default)]
    pub full_access: bool,
    /// Internal, per-call-only sandbox for an automatically approved test/build.
    #[serde(skip)]
    pub(crate) auto_build: bool,
}

impl ToolAccess {
    pub fn prepare(&mut self) -> accordcode_domain::Result<()> {
        use accordcode_domain::AccordError;
        if self.full_access {
            if self.sandbox.is_some() || self.no_network || !self.extra_dirs.is_empty() {
                return Err(AccordError::invalid(
                    "Full access conflicts with sandbox, add-dir and no-network",
                ));
            }
            if nix::unistd::geteuid().is_root() {
                return Err(AccordError::invalid(
                    "Full access must run as an ordinary local user, not root",
                ));
            }
        }
        if !self.extra_dirs.is_empty() {
            self.sandbox.get_or_insert(Sandbox::WorkspaceWrite);
        }
        if self.sandbox.is_some() {
            let cwd = std::env::current_dir()
                .map_err(|_| AccordError::invalid("Cannot resolve workspace"))?;
            if !safe_workspace(&cwd) {
                return Err(AccordError::invalid(
                    "--sandbox requires a non-system workspace",
                ));
            }
            for dir in &mut self.extra_dirs {
                *dir = dir.canonicalize().map_err(|_| {
                    AccordError::invalid(format!("Cannot resolve --add-dir {}", dir.display()))
                })?;
                if !dir.is_dir() || !safe_workspace(dir) {
                    return Err(AccordError::invalid(
                        "--add-dir requires a non-system directory",
                    ));
                }
            }
            self.extra_dirs.sort();
            self.extra_dirs.dedup();
            self.extra_dirs.retain(|dir| !dir.starts_with(&cwd));
        }
        Ok(())
    }

    /// Never propagate a local full-access grant into a paired/plan context.
    pub fn restricted_for_remote_or_plan(&self, plan: bool) -> Self {
        let mut access = self.clone();
        access.host_environment = false;
        access.desktop_environment = false;
        access.auto_build = false;
        if access.full_access {
            access.full_access = false;
            access.sandbox = Some(if plan {
                Sandbox::ReadOnly
            } else {
                Sandbox::WorkspaceWrite
            });
            access.no_network = true;
            access.extra_dirs.clear();
        }
        access
    }

    pub fn read_only(&self) -> bool {
        self.sandbox == Some(Sandbox::ReadOnly)
    }

    pub fn blocked(&self, tool: &str) -> Option<&'static str> {
        if tool == crate::native_browser::NAME
            && (self.no_network
                || self.read_only()
                || !self.desktop_environment
                || !crate::native_browser::available())
        {
            Some(
                "Browser control is available only in the trusted local Desktop process, not paired, read-only or no-network sessions",
            )
        } else if tool == "ssh_remote"
            && (self.no_network
                || self.read_only()
                || !(self.desktop_environment || self.host_environment || self.full_access))
        {
            Some(
                "Host SSH is local-owner only and disabled in paired, read-only and no-network sessions",
            )
        } else if is_mcp_tool(tool) && self.full_access {
            Some(
                "MCP is disabled in full-access mode because its configuration is outside the workspace boundary",
            )
        } else if is_mcp_tool(tool) && (self.no_network || self.read_only()) {
            Some("MCP disabled in read-only and no-network modes")
        } else if self.no_network && matches!(tool, "web_fetch" | "web_search") {
            Some("Web tools are disabled by --no-network")
        } else if self.read_only() && (is_write_tool(tool) || tool == "bash") {
            Some("Writes and shell commands are disabled by --sandbox read-only")
        } else {
            None
        }
    }
}

impl ToolRuntime {
    pub(crate) fn read_path(&self, raw: &str) -> Result<PathBuf, String> {
        let path = resolve_path(&self.root, raw);
        if self.access.sandbox.is_none() {
            return Ok(path);
        }
        let target = path
            .canonicalize()
            .map_err(|e| format!("Cannot resolve path: {e}"))?;
        if !target.starts_with(&self.root)
            && !self
                .access
                .extra_dirs
                .iter()
                .any(|dir| target.starts_with(dir))
        {
            return Err(
                "Path is outside the current workspace sandbox, not evidence that the file is absent on the host. Use local Desktop Auto for ordinary user files, or open its folder; CLI can use --add-dir.".into(),
            );
        }
        if !target.is_dir() && !target.is_file() {
            return Err("Sandbox requires a regular file or directory".into());
        }
        Ok(target)
    }
}

const MAX_WRITE_BYTES: usize = 2 * 1024 * 1024;

pub(crate) fn load_text(path: &Path, max_bytes: usize) -> Result<String, String> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err(format!(
            "expected a regular text file up to {max_bytes} bytes"
        ));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > max_bytes || bytes.contains(&0) {
        return Err("binary or oversized text file".into());
    }
    String::from_utf8(bytes).map_err(|_| "file is not valid UTF-8 text".into())
}

/// Resolve a path for a write operation inside `root` without following
/// symlinks and without letting `..` or absolute paths escape the workspace.
fn writable_path(
    runtime: &ToolRuntime,
    raw: &str,
    tool: &str,
) -> std::result::Result<PathBuf, String> {
    if runtime.read_only || runtime.access.read_only() {
        return Err("Workspace is read-only".into());
    }
    let raw_path = Path::new(raw);
    // Full access still uses conservative structured edit semantics (no
    // symlinks, hardlinks, devices or traversal), but absolute paths no longer
    // need to live under the selected project. OS permissions remain authoritative.
    let unrestricted_root = Path::new("/");
    let root = if runtime.access.full_access && raw_path.is_absolute() {
        unrestricted_root
    } else {
        runtime
            .access
            .extra_dirs
            .iter()
            .find(|dir| raw_path.starts_with(dir))
            .unwrap_or(&runtime.root)
    };
    if (!runtime.access.full_access && !safe_workspace(root))
        || root.canonicalize().as_deref().ok() != Some(root)
    {
        return Err("Editing system or changed workspace roots is disabled".into());
    }
    let relative = if raw_path.is_absolute() {
        raw_path
            .strip_prefix(root)
            .map_err(|_| format!("{tool} path must resolve inside the workspace"))?
    } else {
        raw_path
    };
    let mut clean = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            _ => return Err(format!("{tool} path must resolve inside the workspace")),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(format!("{tool} requires a file path"));
    }
    let components: Vec<_> = clean.components().collect();
    let mut target = root.to_path_buf();
    for (index, component) in components.iter().enumerate() {
        target.push(component);
        let last = index + 1 == components.len();
        match fs::symlink_metadata(&target) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(format!("{tool} does not follow symlinks: {raw}"));
                }
                if last && metadata.is_file() && metadata.nlink() > 1 {
                    return Err(format!("{tool} does not modify hard-linked files: {raw}"));
                }
                if metadata.is_dir() {
                    if last {
                        return Err(format!("{tool} requires a file path"));
                    }
                } else if !last {
                    return Err(format!("{tool} parent is not a directory"));
                } else if !metadata.is_file() {
                    return Err(format!("{tool} requires a regular file"));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(format!("{tool} cannot access path: {raw}")),
        }
    }
    Ok(target)
}

fn create_parent(path: &Path, tool: &str) -> std::result::Result<(), String> {
    if let Some(parent) = path.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        return Err(format!("{tool} create directory failed: {error}"));
    }
    Ok(())
}

fn permission_path_variants(root: &Path, raw: &str) -> Vec<PathBuf> {
    let path = Path::new(raw);
    let absolute = root.join(path);
    let mut variants = vec![path.to_owned(), absolute.clone()];
    if let Ok(relative) = absolute.strip_prefix(root) {
        variants.push(relative.to_owned());
    }
    if let Ok(canonical) = absolute.canonicalize() {
        if let Ok(relative) = canonical.strip_prefix(root) {
            variants.push(relative.to_owned());
        }
        variants.push(canonical);
    }
    variants.sort();
    variants.dedup();
    variants
}
/// A deny must match either spelling of a local path. File move rules apply
/// to the destination too, and apply_patch inherits every edit_file deny.
pub(crate) fn path_denied(rule: &str, name: &str, input: &Value, root: &Path) -> bool {
    if name == "apply_patch" {
        return patch_denied(rule, input, root);
    }
    if name == "read_files" {
        return input["files"].as_array().is_some_and(|files| {
            files.iter().any(|file| {
                let Some(raw) = file["path"].as_str() else {
                    return true;
                };
                permission_path_variants(root, raw).iter().any(|candidate| {
                    let item = json!({"path":candidate});
                    rule_matches(rule, "read_file", &item)
                        || rule.strip_prefix("read_files:").is_some_and(|pattern| {
                            wildcard_match(pattern, &candidate.to_string_lossy())
                        })
                })
            })
        });
    }
    if matches!(name, "file_outline" | "file_stat" | "git_inspect") {
        if let Some(raw) = input["path"].as_str() {
            if name == "git_inspect" && rule.starts_with("read_file:") && !root.join(raw).is_file()
            {
                // A directory summary can encompass denied children.
                return true;
            }
            return permission_path_variants(root, raw).iter().any(|candidate| {
                let item = json!({"path":candidate});
                rule_matches(rule, "read_file", &item) || rule_matches(rule, name, &item)
            });
        }
        // Unscoped Git summaries must not circumvent any read_file deny.
        return name == "git_inspect" && (rule == "read_file" || rule.starts_with("read_file:"));
    }
    let keys: &[&str] = if name == "move_file" {
        &["from", "to"]
    } else if matches!(
        name,
        "read_file" | "edit_file" | "write_file" | "delete_file" | "glob" | "list" | "grep" | "lsp"
    ) {
        &["path"]
    } else {
        return false;
    };
    keys.iter().any(|key| {
        input[*key].as_str().is_some_and(|raw| {
            permission_path_variants(root, raw).iter().any(|candidate| {
                let item = if name == "move_file" {
                    json!({"from":candidate})
                } else {
                    json!({"path":candidate})
                };
                rule_matches(rule, name, &item)
                    || (name == "list" && rule_matches(rule, "glob", &item))
            })
        })
    })
}
pub fn patch_denied(rule: &str, input: &Value, root: &Path) -> bool {
    input["edits"].as_array().is_some_and(|edits| {
        edits.iter().any(|edit| {
            let Some(path) = edit["path"].as_str() else {
                return true;
            };
            permission_path_variants(root, path)
                .iter()
                .any(|candidate| {
                    let item = json!({"path":candidate});
                    rule_matches(rule, "edit_file", &item)
                        || rule.strip_prefix("apply_patch:").is_some_and(|pattern| {
                            wildcard_match(pattern, &candidate.to_string_lossy())
                        })
                })
        })
    })
}

fn apply_patch(runtime: &ToolRuntime, input: &Value, preview: bool) -> ToolOutcome {
    use std::{
        io::{Read, Seek, Write},
        os::unix::fs::OpenOptionsExt,
    };
    struct Change {
        file: fs::File,
        display: String,
        before: String,
        after: String,
    }
    fn save(file: &mut fs::File, text: &str) -> std::io::Result<()> {
        file.rewind()?;
        file.write_all(text.as_bytes())?;
        file.set_len(text.len() as u64)?;
        file.sync_data()
    }
    let Some(edits) = input["edits"]
        .as_array()
        .filter(|v| (1..=32).contains(&v.len()))
    else {
        return ToolOutcome::error("apply_patch requires 1-32 edits");
    };
    let mut changes = std::collections::BTreeMap::<PathBuf, Change>::new();
    for edit in edits {
        let (Some(raw), Some(old), Some(new)) = (
            edit["path"].as_str(),
            edit["old_string"].as_str(),
            edit["new_string"].as_str(),
        ) else {
            return ToolOutcome::error("Each edit requires path, old_string and new_string");
        };
        // Validate components without rejecting legitimate absolute project
        // paths, and stage every spelling of the same target together.
        let parts = raw.strip_prefix('/').unwrap_or(raw);
        if raw.len() > 4096
            || raw.chars().any(char::is_control)
            || parts
                .split('/')
                .any(|p| matches!(p, "" | "." | ".." | ".git"))
            || old.is_empty()
            || new.contains('\0')
        {
            return ToolOutcome::error(
                "Use a relative workspace path or absolute --add-dir path, a unique nonempty old_string and a text replacement",
            );
        }
        let path = match writable_path(runtime, raw, "apply_patch") {
            Ok(p) => p,
            Err(e) => return ToolOutcome::error(e),
        };
        let change = match changes.entry(path.clone()) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                let load = || -> std::io::Result<Change> {
                    let mut file = fs::OpenOptions::new()
                        .read(true)
                        .write(!preview)
                        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                        .open(path)?;
                    if !preview {
                        lock_edit(&file)?;
                    }
                    let meta = file.metadata()?;
                    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_WRITE_BYTES as u64 {
                        return Err(std::io::Error::other(
                            "expected a regular, single-link text file up to 2 MiB",
                        ));
                    }
                    let mut before = String::new();
                    (&mut file)
                        .take(MAX_WRITE_BYTES as u64 + 1)
                        .read_to_string(&mut before)?;
                    if before.len() > MAX_WRITE_BYTES || before.contains('\0') {
                        return Err(std::io::Error::other("invalid text file"));
                    }
                    Ok(Change {
                        file,
                        display: raw.to_owned(),
                        after: before.clone(),
                        before,
                    })
                };
                match load() {
                    Ok(c) => e.insert(c),
                    Err(err) => return ToolOutcome::error(format!("{raw}: {err}")),
                }
            }
        };
        let Some(pos) = change.after.find(old) else {
            return ToolOutcome::error(format!("{raw}: old_string not found"));
        };
        if change.after[pos + old.chars().next().unwrap().len_utf8()..].contains(old) {
            return ToolOutcome::error(format!("{raw}: ambiguous match; include more context"));
        }
        if change.after.len() - old.len() + new.len() > MAX_WRITE_BYTES {
            return ToolOutcome::error(format!("{raw}: result exceeds 2 MiB"));
        }
        change.after.replace_range(pos..pos + old.len(), new);
    }
    changes.retain(|_, c| c.before != c.after);
    let mut diff = String::new();
    for c in changes.values() {
        diff.push_str(&simple_diff(&c.before, &c.after, &c.display));
        if diff.len() > 256 * 1024 {
            return ToolOutcome::error("Patch preview exceeds 256 KiB. Split the changes.");
        }
    }
    if !preview {
        // Keep the original descriptors open so rollback never follows a replaced path.
        let mut applied = Vec::new();
        for c in changes.values_mut() {
            let path = c.display.clone();
            let mut current = Vec::new();
            let check = c.file.rewind().and_then(|_| {
                (&mut c.file)
                    .take(c.before.len() as u64 + 1)
                    .read_to_end(&mut current)
            });
            let write = if check.is_err() || current != c.before.as_bytes() {
                Err(std::io::Error::other(
                    "File changed during patch or could not be re-read",
                ))
            } else {
                let result = save(&mut c.file, &c.after);
                applied.push((path.clone(), &mut c.file, &c.before));
                result
            };
            if let Err(err) = write {
                let mut failed = Vec::new();
                for (name, file, text) in applied.into_iter().rev() {
                    if save(file, text).is_err() {
                        failed.push(name);
                    }
                }
                return ToolOutcome::error(format!(
                    "Write failed for {path}: {err}. Rollback failures: {failed:?}"
                ));
            }
        }
    }
    let mut result = ToolOutcome::ok(format!("apply_patch: {} files changed", changes.len()));
    result.files_changed = changes.values().map(|c| c.display.clone()).collect();
    result.diff = Some(diff);
    result
}

fn edit_file(runtime: &ToolRuntime, input: &Value) -> ToolOutcome {
    edit_file_impl(runtime, input, false)
}

pub(crate) fn preview_edit(runtime: &ToolRuntime, input: &Value) -> ToolOutcome {
    edit_file_impl(runtime, input, true)
}

/// Preview the proposed change for any file-modifying tool.
pub(crate) fn preview_change(runtime: &ToolRuntime, name: &str, input: &Value) -> ToolOutcome {
    match name {
        "apply_patch" => apply_patch(runtime, input, true),
        "write_file" => write_file_impl(runtime, input, true),
        "delete_file" => delete_file_impl(runtime, input, true),
        "move_file" => move_file_impl(runtime, input, true),
        _ => preview_edit(runtime, input),
    }
}

// Coordinate independent CLI processes editing the same inode. Never wait
// while holding other patch locks. A conflict rejects the batch before writes.
fn lock_edit(file: &fs::File) -> std::io::Result<()> {
    file.try_lock().map_err(|e| match e {
        fs::TryLockError::WouldBlock => std::io::Error::other("File busy with another edit"),
        fs::TryLockError::Error(e) => e,
    })
}

fn checked_write_text(path: &Path, before: Option<&str>, content: &str) -> std::io::Result<()> {
    use std::{
        io::{Read, Seek, Write},
        os::unix::fs::OpenOptionsExt,
    };
    let mut options = fs::OpenOptions::new();
    options
        .write(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    if before.is_none() {
        // A file that appeared after preview/validation must not be overwritten.
        let mut file = options.create_new(true).open(path)?;
        file.write_all(content.as_bytes())?;
        return file.sync_data();
    }
    let old = before.unwrap();
    let mut file = options.read(true).open(path)?;
    lock_edit(&file)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_WRITE_BYTES as u64 {
        return Err(std::io::Error::other(
            "expected a regular single-link text file",
        ));
    }
    let mut current = Vec::new();
    (&mut file)
        .take(old.len() as u64 + 1)
        .read_to_end(&mut current)?;
    if current != old.as_bytes() {
        return Err(std::io::Error::other(
            "file changed before writing; retry review",
        ));
    }
    let save = |f: &mut fs::File, value: &str| -> std::io::Result<()> {
        f.rewind()?;
        f.write_all(value.as_bytes())?;
        f.set_len(value.len() as u64)?;
        f.sync_data()
    };
    if let Err(error) = save(&mut file, content) {
        let restored = save(&mut file, old).is_ok();
        return Err(std::io::Error::other(format!(
            "{error}; rollback successful: {restored}"
        )));
    }
    Ok(())
}

fn write_file(runtime: &ToolRuntime, input: &Value) -> ToolOutcome {
    write_file_impl(runtime, input, false)
}

fn write_file_impl(runtime: &ToolRuntime, input: &Value, preview: bool) -> ToolOutcome {
    let raw = input["path"].as_str().unwrap_or("");
    if raw.is_empty() {
        return ToolOutcome::error("write_file requires path");
    }
    let Some(content) = input["content"].as_str() else {
        return ToolOutcome::error("write_file requires content string");
    };
    if content.contains('\0') {
        return ToolOutcome::error("write_file requires text without NUL bytes");
    }
    if content.len() > MAX_WRITE_BYTES {
        return ToolOutcome::error(format!(
            "write_file content exceeds {MAX_WRITE_BYTES} bytes"
        ));
    }
    let target = match writable_path(runtime, raw, "write_file") {
        Ok(path) => path,
        Err(message) => return ToolOutcome::error(message),
    };
    let exists = target.exists();
    if exists {
        match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return ToolOutcome::error("write_file requires a regular file"),
            Err(error) => return ToolOutcome::error(format!("write_file failed: {error}")),
        }
        if !input["overwrite"].as_bool().unwrap_or(false) {
            return ToolOutcome::error(format!(
                "write_file: {raw} already exists; use edit_file or pass overwrite=true"
            ));
        }
    }
    let original = if exists {
        match load_text(&target, MAX_WRITE_BYTES) {
            Ok(content) => content,
            Err(error) => return ToolOutcome::error(format!("write_file failed: {error}")),
        }
    } else {
        String::new()
    };
    if exists && original == content {
        return ToolOutcome::ok(format!("write_file: {raw} unchanged"));
    }
    if !preview {
        if let Err(error) = create_parent(&target, "write_file") {
            return ToolOutcome::error(error);
        }
        if let Err(error) =
            checked_write_text(&target, exists.then_some(original.as_str()), content)
        {
            return ToolOutcome::error(format!("write_file failed: {error}"));
        }
    }
    let verb = match (preview, exists) {
        (true, true) => "would overwrite",
        (true, false) => "would create",
        (false, true) => "overwrote",
        (false, false) => "created",
    };
    let mut outcome = ToolOutcome::ok(format!("write_file: {verb} {raw}"));
    outcome.diff = Some(simple_diff(&original, content, raw));
    if !preview {
        outcome.files_changed.push(raw.to_owned());
    }
    outcome
}

fn delete_file(runtime: &ToolRuntime, input: &Value) -> ToolOutcome {
    delete_file_impl(runtime, input, false)
}

fn delete_file_impl(runtime: &ToolRuntime, input: &Value, preview: bool) -> ToolOutcome {
    let raw = input["path"].as_str().unwrap_or("");
    if raw.is_empty() {
        return ToolOutcome::error("delete_file requires path");
    }
    let path = match writable_path(runtime, raw, "delete_file") {
        Ok(path) => path,
        Err(message) => return ToolOutcome::error(message),
    };
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return ToolOutcome::error("delete_file requires a regular file"),
        Err(_) => return ToolOutcome::error(format!("delete_file: {raw} does not exist")),
    }
    let original = load_text(&path, MAX_WRITE_BYTES).ok();
    if !preview && let Err(error) = fs::remove_file(&path) {
        return ToolOutcome::error(format!("delete_file failed: {error}"));
    }
    let mut outcome = ToolOutcome::ok(format!(
        "delete_file: {} {raw}",
        if preview { "would delete" } else { "deleted" }
    ));
    if let Some(original) = original {
        outcome.diff = Some(simple_diff(&original, "", raw));
    } else {
        outcome
            .output
            .push_str(" (binary or oversized file; text diff unavailable)");
    }
    if !preview {
        outcome.files_changed.push(raw.to_owned());
    }
    outcome
}

fn move_file(runtime: &ToolRuntime, input: &Value) -> ToolOutcome {
    move_file_impl(runtime, input, false)
}

fn move_file_impl(runtime: &ToolRuntime, input: &Value, preview: bool) -> ToolOutcome {
    let from_raw = input["from"].as_str().unwrap_or("");
    let to_raw = input["to"].as_str().unwrap_or("");
    if from_raw.is_empty() || to_raw.is_empty() {
        return ToolOutcome::error("move_file requires from and to");
    }
    let from = match writable_path(runtime, from_raw, "move_file") {
        Ok(path) => path,
        Err(message) => return ToolOutcome::error(message),
    };
    let to = match writable_path(runtime, to_raw, "move_file") {
        Ok(path) => path,
        Err(message) => return ToolOutcome::error(message),
    };
    if from == to {
        return ToolOutcome::ok(format!("move_file: {from_raw} unchanged"));
    }
    match fs::symlink_metadata(&from) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return ToolOutcome::error("move_file requires a regular file"),
        Err(_) => return ToolOutcome::error(format!("move_file: {from_raw} does not exist")),
    }
    if let Ok(destination) = fs::symlink_metadata(&to) {
        if destination.is_dir() {
            return ToolOutcome::error("move_file destination is a directory");
        }
        if !input["overwrite"].as_bool().unwrap_or(false) {
            return ToolOutcome::error(format!(
                "move_file: {to_raw} already exists; pass overwrite=true"
            ));
        }
    }
    if !preview {
        if let Err(error) = create_parent(&to, "move_file") {
            return ToolOutcome::error(error);
        }
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        let moved = if input["overwrite"] == true {
            fs::rename(&from, &to)
        } else {
            use nix::fcntl::{AT_FDCWD, RenameFlags, renameat2};
            renameat2(
                AT_FDCWD,
                &from,
                AT_FDCWD,
                &to,
                RenameFlags::RENAME_NOREPLACE,
            )
            .map_err(std::io::Error::from)
        };
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        let moved = fs::rename(&from, &to);
        if let Err(error) = moved {
            return ToolOutcome::error(format!("move_file failed: {error}"));
        }
    }
    let mut outcome = ToolOutcome::ok(format!(
        "move_file: {} {from_raw} -> {to_raw}",
        if preview { "would move" } else { "moved" }
    ));
    if !preview {
        outcome.files_changed.push(from_raw.to_owned());
        outcome.files_changed.push(to_raw.to_owned());
    }
    outcome
}

fn edit_file_impl(runtime: &ToolRuntime, input: &Value, preview: bool) -> ToolOutcome {
    let raw = input["path"].as_str().unwrap_or("");
    if raw.is_empty() {
        return ToolOutcome::error("edit_file requires path");
    }
    let Some(old) = input["old_string"]
        .as_str()
        .or_else(|| input["oldString"].as_str())
        .or_else(|| input["search"].as_str())
    else {
        return ToolOutcome::error("edit_file requires old_string");
    };
    let Some(new) = input["new_string"]
        .as_str()
        .or_else(|| input["newString"].as_str())
        .or_else(|| input["replace"].as_str())
    else {
        return ToolOutcome::error("edit_file requires new_string");
    };
    if new.contains('\0') || old.contains('\0') {
        return ToolOutcome::error("edit_file requires text without NUL bytes");
    }
    let path = match writable_path(runtime, raw, "edit_file") {
        Ok(path) => path,
        Err(message) => return ToolOutcome::error(message),
    };
    if !path.exists() {
        if !old.is_empty() {
            return ToolOutcome::error(format!(
                "edit_file: {raw} does not exist. Pass an empty old_string to create a new file."
            ));
        }
        if new.len() > MAX_WRITE_BYTES {
            return ToolOutcome::error(format!(
                "edit_file content exceeds {MAX_WRITE_BYTES} bytes"
            ));
        }
        if !preview {
            if let Err(error) = create_parent(&path, "edit_file") {
                return ToolOutcome::error(error);
            }
            if let Err(error) = checked_write_text(&path, None, new) {
                return ToolOutcome::error(format!("edit_file write failed: {error}"));
            }
        }
        let mut outcome = ToolOutcome::ok(format!(
            "edit_file: {} {raw}",
            if preview { "would create" } else { "created" }
        ));
        outcome.diff = Some(simple_diff("", new, raw));
        if !preview {
            outcome.files_changed.push(raw.to_owned());
        }
        return outcome;
    }
    if old.is_empty() {
        return ToolOutcome::error("edit_file requires non-empty old_string for existing files");
    }
    if fs::metadata(&path)
        .map(|metadata| !metadata.is_file())
        .unwrap_or(true)
    {
        return ToolOutcome::error("edit_file requires a regular file");
    }
    let original = match load_text(&path, MAX_WRITE_BYTES) {
        Ok(content) => content,
        Err(error) => return ToolOutcome::error(format!("edit_file failed: {error}")),
    };
    let replace_all = input["replace_all"].as_bool().unwrap_or(false);
    let Some(position) = original.find(old) else {
        let excerpt: String = original.chars().take(1200).collect();
        let searched: String = old.chars().take(600).collect();
        return ToolOutcome::error(format!(
            "edit_file: search text was not found in {raw}.\nI searched for:\n---\n{searched}\n---\nCurrent file excerpt ({} bytes total):\n---\n{excerpt}\n---",
            original.len()
        ));
    };
    let first_char = old.chars().next().unwrap().len_utf8();
    if !replace_all && original[position + first_char..].contains(old) {
        return ToolOutcome::error(format!(
            "edit_file: ambiguous match in {raw}; include more exact context"
        ));
    }
    let count = if replace_all {
        original.matches(old).count()
    } else {
        1
    };
    let Some(updated_len) = original
        .len()
        .checked_sub(old.len().saturating_mul(count))
        .and_then(|len| len.checked_add(new.len().saturating_mul(count)))
    else {
        return ToolOutcome::error("edit_file result size overflow");
    };
    if updated_len > MAX_WRITE_BYTES {
        return ToolOutcome::error("edit_file result exceeds 2 MiB");
    }
    // Reject overlapping occurrences even with replace_all, avoiding accidental partial changes.
    if replace_all
        && original.match_indices(old).any(|(pos, _)| {
            let after_first = pos + first_char;
            let search_end = original
                .len()
                .min(pos.saturating_add(old.len().saturating_mul(2)));
            let mut end = search_end;
            while !original.is_char_boundary(end) {
                end -= 1;
            }
            original[after_first..end]
                .find(old)
                .is_some_and(|next| next + first_char < old.len())
        })
    {
        return ToolOutcome::error("edit_file: overlapping matches; provide a unique fragment");
    }
    let updated = if replace_all {
        original.replace(old, new)
    } else {
        let mut text = original.clone();
        text.replace_range(position..position + old.len(), new);
        text
    };
    if updated == original {
        return ToolOutcome::ok(format!("edit_file: {raw} unchanged"));
    }
    if !preview && let Err(error) = checked_write_text(&path, Some(&original), &updated) {
        return ToolOutcome::error(format!("edit_file write failed: {error}"));
    }
    let diff = simple_diff(&original, &updated, raw);
    let mut outcome = ToolOutcome::ok(format!(
        "edit_file: {} {raw}{}",
        if preview { "would update" } else { "updated" },
        if replace_all {
            " (all occurrences)"
        } else {
            ""
        }
    ));
    outcome.diff = Some(diff);
    if !preview {
        outcome.files_changed.push(raw.to_owned());
    }
    outcome
}

fn simple_diff(old: &str, new: &str, path: &str) -> String {
    if old == new {
        return String::new();
    }
    let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
    let mut diff = format!("--- a/{path}\n+++ b/{path}\n");
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_count = old_lines.len() - prefix - suffix;
    let new_count = new_lines.len() - prefix - suffix;
    diff.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        if old_count == 0 { prefix } else { prefix + 1 },
        old_count,
        if new_count == 0 { prefix } else { prefix + 1 },
        new_count
    ));
    for (marker, lines) in [
        ('-', &old_lines[prefix..old_lines.len() - suffix]),
        ('+', &new_lines[prefix..new_lines.len() - suffix]),
    ] {
        for line in lines {
            diff.push(marker);
            diff.push_str(line);
            if !line.ends_with('\n') {
                diff.push_str("\n\\ No newline at end of file\n");
            }
        }
    }
    diff
}

fn glob(runtime: &ToolRuntime, input: &Value, cancellation: &Cancellation) -> ToolOutcome {
    crate::file_search::glob(runtime, input, cancellation)
}

fn list(runtime: &ToolRuntime, input: &Value, cancellation: &Cancellation) -> ToolOutcome {
    crate::file_search::list(runtime, input, cancellation)
}

#[cfg(test)]
fn grep(runtime: &ToolRuntime, input: &Value, cancellation: &Cancellation) -> ToolOutcome {
    crate::file_search::grep(runtime, input, cancellation, &[])
}

#[derive(Default)]
pub struct BashJobs {
    pub(crate) scope: Option<crate::shell_terminal::Scope>,
    next: u64,
    active: std::collections::HashMap<u64, BashJob>,
}

struct BashJob {
    cancel: Cancellation,
    task: tokio::task::JoinHandle<ToolOutcome>,
}

impl Drop for BashJob {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub(crate) fn cancel_session_terminals(session: &str) -> bool {
    crate::shell_terminal::cancel_session(session)
}

async fn bash(runtime: &ToolRuntime, input: &Value, cancellation: &Cancellation) -> ToolOutcome {
    let Some(object) = input.as_object() else {
        return ToolOutcome::error("bash requires an object");
    };
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "command"
                | "timeout_ms"
                | "request_approval"
                | "background"
                | "interactive"
                | "tty"
                | "job_id"
                | "action"
                | "text"
        )
    }) {
        return ToolOutcome::error("Unknown bash argument");
    }
    if input.get("job_id").is_some() || input.get("action").is_some() {
        let Some(id) = input["job_id"].as_u64().filter(|id| *id > 0) else {
            return ToolOutcome::error("Provide a positive job_id");
        };
        if input.get("command").is_some()
            || input.get("background").is_some()
            || input.get("interactive").is_some()
            || input.get("tty").is_some()
            || input.get("timeout_ms").is_some()
            || input.get("request_approval").is_some()
        {
            return ToolOutcome::error("Job actions cannot include launch flags");
        }
        if input.get("text").is_some() && input["action"] != "write" {
            return ToolOutcome::error("text is allowed only for interactive write");
        }
        if id >= 1_000_001 {
            let scope = runtime.jobs.lock().unwrap().scope.clone();
            let Some(scope) = scope else {
                return ToolOutcome::error("No terminal session scope");
            };
            return crate::shell_terminal::action(runtime, &scope, id, input, cancellation).await;
        }

        let (Some(id), Some(action @ ("status" | "wait" | "cancel"))) =
            (input["job_id"].as_u64(), input["action"].as_str())
        else {
            return ToolOutcome::error("Provide job_id and action: status, wait or cancel");
        };
        if input.get("command").is_some() || input.get("background").is_some() {
            return ToolOutcome::error("Job actions cannot include a command or background flag");
        }
        let mut job = {
            let mut jobs = runtime.jobs.lock().unwrap();
            let Some(job) = jobs.active.get(&id) else {
                return ToolOutcome::error("Unknown or already collected bash job");
            };
            if action == "status" {
                return ToolOutcome::ok(if job.task.is_finished() {
                    "finished; use wait for output"
                } else {
                    "running"
                });
            }
            jobs.active.remove(&id).unwrap()
        };
        if action == "cancel" {
            job.cancel.cancel();
        }
        return (&mut job.task)
            .await
            .unwrap_or_else(|_| ToolOutcome::error("Background command failed"));
    }
    if ["background", "interactive", "tty", "request_approval"]
        .iter()
        .any(|key| input.get(*key).is_some_and(|flag| !flag.is_boolean()))
    {
        return ToolOutcome::error("background, interactive and tty must be boolean");
    }
    if input.get("text").is_some()
        || input
            .get("command")
            .is_some_and(|c| c.as_str().is_none_or(|s| s.len() > 65_536))
        || input
            .get("timeout_ms")
            .is_some_and(|t| t.as_u64().is_none_or(|n| !(100..=1_800_000).contains(&n)))
    {
        return ToolOutcome::error("Invalid bash launch arguments");
    }
    if input["interactive"] == true {
        if input["background"] == true {
            return ToolOutcome::error("interactive and background are mutually exclusive");
        }
        let scope = runtime.jobs.lock().unwrap().scope.clone();
        let Some(scope) = scope else {
            return ToolOutcome::error("Interactive terminals require an active chat session");
        };
        return crate::shell_terminal::start(runtime, &scope, input, cancellation).await;
    }
    if input["background"] != true {
        return crate::shell_terminal::run_shell(
            &runtime.root,
            &runtime.access,
            input,
            cancellation,
            runtime.output.clone(),
        )
        .await;
    }
    if input["command"].as_str().unwrap_or("").trim().is_empty() || cancellation.is_cancelled() {
        return ToolOutcome::error("Missing command or cancelled turn");
    }
    let mut jobs = runtime.jobs.lock().unwrap();
    if jobs.active.len() >= 4 {
        return ToolOutcome::error("Collect a job with wait first (limit 4)");
    }
    jobs.next += 1;
    let id = jobs.next;
    let root = runtime.root.clone();
    let access = runtime.access.clone();
    let input = input.clone();
    let parent = cancellation.clone();
    let cancel = Cancellation::default();
    let child = cancel.clone();
    let task = tokio::spawn(async move {
        let shell = crate::shell_terminal::run_shell(&root, &access, &input, &child, None);
        tokio::pin!(shell);
        tokio::select! {
            result = &mut shell => result,
            _ = wait_cancel(&parent) => {
                child.cancel();
                shell.await
            }
        }
    });
    jobs.active.insert(id, BashJob { cancel, task });
    ToolOutcome::ok(format!(
        "Queued bash job_id={id}. Use wait to collect output before ending this turn."
    ))
}

async fn wait_cancel(cancellation: &Cancellation) {
    crate::shell_terminal::wait_cancel(cancellation).await;
}

fn todo_write(runtime: &ToolRuntime, input: &Value) -> ToolOutcome {
    let Some(items) = input["todos"].as_array().filter(|v| v.len() <= 64) else {
        return ToolOutcome::error("todo_write requires at most 64 todos");
    };
    let mut todos = Vec::new();
    for item in items {
        let Some(content) = item["content"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= 512)
        else {
            return ToolOutcome::error("Each todo requires 1-512 characters of content");
        };
        let Some(status) = item["status"]
            .as_str()
            .filter(|s| matches!(*s, "pending" | "in_progress" | "completed"))
        else {
            return ToolOutcome::error(
                "Invalid todo status; use pending, in_progress, or completed",
            );
        };
        todos.push(TodoItem {
            content: content.to_owned(),
            status: status.to_owned(),
        });
    }
    let mut guard = runtime.todos.lock().unwrap();
    *guard = todos;
    let rendered = guard
        .iter()
        .map(|todo| {
            format!(
                "[{}{}] {}",
                if todo.status == "completed" {
                    "x"
                } else if todo.status == "in_progress" {
                    "~"
                } else {
                    " "
                },
                todo.status,
                todo.content
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    ToolOutcome::ok(if rendered.is_empty() {
        "Todo list cleared.".to_owned()
    } else {
        format!("Todo list updated:\n{rendered}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "accordcode-tools-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .unwrap();
        dir
    }

    fn runtime(root: &Path) -> ToolRuntime {
        ToolRuntime {
            output: None,
            access: Default::default(),
            jobs: Default::default(),
            root: root.to_path_buf(),
            todos: Arc::new(Mutex::new(Vec::new())),
            read_only: false,
        }
    }

    #[test]
    fn discovered_skill_manifest_is_exact_and_read_only() {
        let root = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".agents/skills/task-observer");
        fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("SKILL.md");
        let text = "---\nname: task-observer\ndescription: Fixture\n---\nreviewed instructions\n";
        fs::write(&manifest, text).unwrap();
        let sibling = dir.join("secret.txt");
        fs::write(&sibling, "private data").unwrap();
        let mut rt = runtime(root.path());
        rt.access.sandbox = Some(Sandbox::WorkspaceWrite);
        let input = json!({"path":manifest,"start_line":5,"end_line":5});
        let approved = read_file_with_skills(&rt, &input, Some(home.path()));
        assert!(!approved.is_error && approved.output.contains("reviewed instructions"));
        assert!(read_file_with_skills(&rt, &input, None).is_error);
        assert!(read_file_with_skills(&rt, &json!({"path":sibling}), Some(home.path())).is_error);
        assert!(rt.read_path(manifest.to_str().unwrap()).is_err());
        assert!(writable_path(&rt, manifest.to_str().unwrap(), "edit_file").is_err());
        let shadow = root.path().join(".agents/skills/task-observer");
        fs::create_dir_all(&shadow).unwrap();
        fs::write(shadow.join("SKILL.md"), text).unwrap();
        assert!(read_file_with_skills(&rt, &input, Some(home.path())).is_error);
        fs::remove_dir_all(&shadow).unwrap();
        fs::write(
            &manifest,
            text.replace(
                "description: Fixture",
                "description: Fixture\ndisable-model-invocation: true",
            ),
        )
        .unwrap();
        assert!(read_file_with_skills(&rt, &input, Some(home.path())).is_error);
        fs::remove_file(&manifest).unwrap();
        std::os::unix::fs::symlink(&sibling, &manifest).unwrap();
        assert!(read_file_with_skills(&rt, &input, Some(home.path())).is_error);
        fs::remove_file(&manifest).unwrap();
        fs::write(&sibling, text).unwrap();
        fs::hard_link(&sibling, &manifest).unwrap();
        assert!(read_file_with_skills(&rt, &input, Some(home.path())).is_error);
        fs::remove_file(&manifest).unwrap();
        fs::write(&manifest, text).unwrap();
        let alias = home.path().join("alias");
        std::os::unix::fs::symlink(&dir, &alias).unwrap();
        assert!(
            read_file_with_skills(
                &rt,
                &json!({"path":alias.join("SKILL.md")}),
                Some(home.path())
            )
            .is_error
        );
        fs::write(&manifest, "x".repeat(128 * 1024 + 1)).unwrap();
        assert!(read_file_with_skills(&rt, &input, Some(home.path())).is_error);
    }

    #[tokio::test]
    async fn read_file_denials_are_enforced_at_execution_boundary() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = runtime(root.path());
        rt.access.sandbox = Some(Sandbox::WorkspaceWrite);
        fs::write(root.path().join("hidden.txt"), "private").unwrap();
        let mut config = AppConfig::default();
        config.permissions.deny.push("read_file:*hidden.txt".into());
        let outcome = execute(
            &rt,
            "read_file",
            &json!({"path":"hidden.txt"}),
            &Cancellation::default(),
            &config,
        )
        .await;
        assert!(outcome.is_error && !outcome.output.contains("private"));
        let storage = tempfile::tempdir().unwrap();
        let store = crate::config::ConfigStore::open(storage.path()).unwrap();
        fs::create_dir(root.path().join(".accordcode")).unwrap();
        fs::write(
            root.path().join(".accordcode/config.local.json"),
            r#"{"deny_tools":["read_file"]}"#,
        )
        .unwrap();
        let config = store.trust_and_load(root.path()).unwrap();
        let outcome = execute(
            &rt,
            "read_file",
            &json!({"path":"hidden.txt"}),
            &Cancellation::default(),
            &config,
        )
        .await;
        assert!(outcome.is_error && !outcome.output.contains("private"));
    }

    #[tokio::test]
    async fn discovered_skill_dispatcher_trust_test() {
        // Child process avoids changing HOME in the parallel Rust tests. The
        // real tool dispatcher sees exactly the synthetic user skill root.
        const FIXTURE: &str = "ACCORDCODE_SKILL_DISPATCH_TEST";
        let Some(fixture) = std::env::var_os(FIXTURE) else {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path().join("home");
            fs::create_dir(&home).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("tools::tests::discovered_skill_dispatcher_trust_test")
                .arg("--nocapture")
                .env(FIXTURE, tmp.path())
                .env("HOME", &home)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(
                String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "child test did not run"
            );
            return;
        };
        let fixture = PathBuf::from(fixture);
        let home = fixture.join("home");
        let work = fixture.join("workspace");
        fs::create_dir(&work).unwrap();
        let dir = home.join(".agents/skills/task-observer");
        fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("SKILL.md");
        let sibling = dir.join("private.txt");
        fs::write(
            &manifest,
            "---\nname: task-observer\ndescription: read task\n---\nTASK-FIXTURE-INSTRUCTIONS\n",
        )
        .unwrap();
        fs::write(&sibling, "SECRET-FIXTURE").unwrap();
        let dir2 = home.join(".agents/skills/token-conservation");
        fs::create_dir_all(&dir2).unwrap();
        let token = dir2.join("SKILL.md");
        fs::write(&token,"---\nname: token-conservation\ndescription: save tokens\n---\nTOKEN-FIXTURE-INSTRUCTIONS\n").unwrap();
        let mut rt = runtime(&work);
        rt.access.sandbox = Some(Sandbox::WorkspaceWrite);
        let input = json!({"path":manifest});
        let cancel = Cancellation::default();
        let mut config = AppConfig::default();
        assert!(
            execute(&rt, "read_file", &input, &cancel, &config)
                .await
                .is_error
        );
        assert!(
            !crate::agent::system_prompt(work.to_str().unwrap(), None, false)
                .contains("task-observer")
        );
        assert!(config.trust_directory(&work));
        let system = crate::agent::system_prompt(work.to_str().unwrap(), None, true);
        assert!(
            system.contains(manifest.to_str().unwrap()) && system.contains(token.to_str().unwrap())
        );
        for (path, expected) in [
            (&manifest, "TASK-FIXTURE-INSTRUCTIONS"),
            (&token, "TOKEN-FIXTURE-INSTRUCTIONS"),
        ] {
            let result = execute(&rt, "read_file", &json!({"path":path}), &cancel, &config).await;
            assert!(
                !result.is_error && result.output.contains(expected),
                "{}",
                result.output
            );
        }
        let outcome = execute(&rt, "read_file", &json!({"path":sibling}), &cancel, &config).await;
        assert!(outcome.is_error && !outcome.output.contains("SECRET-FIXTURE"));
        assert!(rt.read_path(manifest.to_str().unwrap()).is_err());
        assert!(
            execute(
                &rt,
                "write_file",
                &json!({"path":manifest,"content":"changed","overwrite":true}),
                &cancel,
                &config
            )
            .await
            .is_error
        );
        assert!(
            fs::read_to_string(&manifest)
                .unwrap()
                .contains("TASK-FIXTURE-INSTRUCTIONS")
        );
        assert!(
            execute(
                &rt,
                "read_files",
                &json!({"files":[{"path":manifest}]}),
                &cancel,
                &config
            )
            .await
            .is_error
        );
        rt.access.sandbox = Some(Sandbox::ReadOnly);
        assert!(
            !execute(&rt, "read_file", &input, &cancel, &config)
                .await
                .is_error
        );
        config
            .permissions
            .deny
            .push(format!("read_file:{}", manifest.display()));
        assert!(
            execute(&rt, "read_file", &input, &cancel, &config)
                .await
                .is_error
        );
        assert!(
            !execute(&rt, "read_file", &json!({"path":token}), &cancel, &config)
                .await
                .is_error
        );
    }

    #[tokio::test]
    async fn cancelled_tool_does_not_write() {
        let root = temp_dir("cancelled-write");
        let runtime = runtime(&root);
        let cancellation = Cancellation::default();
        cancellation.cancel();
        let outcome = execute(
            &runtime,
            "write_file",
            &json!({"path":"never.txt","content":"no"}),
            &cancellation,
            &AppConfig::default(),
        )
        .await;
        assert!(outcome.is_error);
        assert!(!root.join("never.txt").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn permission_wildcards_handle_unicode_and_repeated_stars() {
        assert!(wildcard_match("", ""));
        assert!(wildcard_match("*", ""));
        assert!(wildcard_match("?*界", "世世界"));
        assert!(!wildcard_match("?", "世界"));
        assert!(!wildcard_match(
            &format!("{}b", "*a".repeat(40)),
            &"a".repeat(80)
        ));
    }

    #[test]
    fn write_tool_permissions_and_descriptions() {
        assert_eq!(
            permission_pattern("write_file", &json!({"path": "src/a.rs"})),
            "write_file:src/a.rs"
        );
        assert_eq!(
            permission_pattern("delete_file", &json!({"path": "old.rs"})),
            "delete_file:old.rs"
        );
        assert_eq!(
            permission_pattern("move_file", &json!({"from": "a.rs", "to": "b.rs"})),
            "move_file:a.rs"
        );
        assert!(rule_matches(
            "write_file:src/*",
            "write_file",
            &json!({"path": "src/lib.rs"})
        ));
        assert!(!rule_matches(
            "write_file:src/*",
            "write_file",
            &json!({"path": "tests/lib.rs"})
        ));
        assert!(rule_matches(
            "delete_file:*",
            "delete_file",
            &json!({"path": "old.rs"})
        ));
        assert!(rule_matches(
            "move_file:src/*",
            "move_file",
            &json!({"from": "src/old.rs", "to": "src/new.rs"})
        ));
        for name in ["write_file", "delete_file", "move_file"] {
            assert!(TOOL_NAMES.contains(&name));
            assert!(definitions().iter().any(|tool| tool.name == name));
            assert!(is_write_tool(name));
        }
        assert_eq!(
            description_for("move_file", &json!({"from": "a", "to": "b"})),
            "a -> b"
        );
    }

    #[test]
    fn read_file_notebook_pages_sources_and_preserves_raw_access() {
        let dir = temp_dir("notebook");
        let rt = runtime(&dir);
        let path = dir.join("demo.ipynb");
        let data = json!({"cells":[
            {"cell_type":"markdown","source":"Привет"},
            {"cell_type":"code","source":["print(","1)\n"],"outputs":[{"text":"SECRET"}]}
        ]});
        fs::write(&path, data.to_string()).unwrap();
        let read = |input| read_file(&rt, &input);
        let page = read(json!({"path":"demo.ipynb","start_line":3})).output;
        assert!(page.contains("cell 2 (code)"));
        assert!(page.contains("4 | print(1)"));
        assert!(!page.contains("SECRET") && !page.contains("Привет"));
        assert!(
            read(json!({"path":"demo.ipynb","raw":true}))
                .output
                .contains("SECRET")
        );
        fs::write(&path, "{}").unwrap();
        assert!(read(json!({"path":"demo.ipynb"})).is_error);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn apply_patch_checks_entire_batch_before_writing() {
        let dir = temp_dir("multi-patch");
        let rt = runtime(&dir);
        let a = dir.join("a");
        let b = dir.join("b");
        fs::write(&a, "alpha").unwrap();
        fs::write(&b, "яяя").unwrap();
        let patch = |path: &str, old: &str| {
            json!({"edits":[
                {"path":"a","old_string":"alpha","new_string":"beta"},
                {"path":"a","old_string":"bet","new_string":"delt"},
                {"path":path,"old_string":old,"new_string":"B"}
            ]})
        };
        std::os::unix::fs::symlink(&b, dir.join("link")).unwrap();
        for bad in [
            patch("b", "яя"),
            patch("b", ""),
            patch("b", "missing"),
            patch("link", "яяя"),
            patch("../b", "яяя"),
            patch("./b", "яяя"),
        ] {
            assert!(apply_patch(&rt, &bad, false).is_error);
            assert_eq!(fs::read_to_string(&a).unwrap(), "alpha");
            assert_eq!(fs::read_to_string(&b).unwrap(), "яяя");
        }
        let good = patch("b", "яяя");
        assert!(is_write_tool("apply_patch"));
        assert!(patch_denied("edit_file:b", &good, &dir));
        assert!(patch_denied("apply_patch:b", &good, &dir));
        assert!(!rule_matches("apply_patch:a", "apply_patch", &good));
        let preview = preview_change(&rt, "apply_patch", &good);
        assert!(preview.diff.as_ref().unwrap().contains("+++ b/b"));
        assert_eq!(fs::read_to_string(&a).unwrap(), "alpha");
        let done = apply_patch(&rt, &good, false);
        assert_eq!(done.files_changed, ["a", "b"]);
        assert_eq!(done.diff, preview.diff);
        assert_eq!(fs::read_to_string(a).unwrap(), "delta");
        assert_eq!(fs::read_to_string(b).unwrap(), "B");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deny_rules_match_absolute_relative_and_move_destination() {
        let dir = temp_dir("deny-variants");
        let p = dir.join("secret");
        fs::write(&p, "fixture").unwrap();
        assert!(path_denied(
            "write_file:secret",
            "write_file",
            &json!({"path":p}),
            &dir
        ));
        assert!(path_denied(
            &format!("read_file:{}", p.display()),
            "read_file",
            &json!({"path":"secret"}),
            &dir
        ));
        assert!(path_denied(
            "move_file:secret",
            "move_file",
            &json!({"from":"a","to":p}),
            &dir
        ));
        assert!(patch_denied(
            "edit_file:secret",
            &json!({"edits":[{"path":p}]}),
            &dir
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn absolute_and_relative_patch_names_share_staged_file() {
        let dir = temp_dir("absolute-patch");
        let rt = runtime(&dir);
        let path = dir.join("a");
        fs::write(&path, "alpha").unwrap();
        let patch = json!({"edits":[
            {"path":"a","old_string":"alpha","new_string":"beta"},
            {"path":path,"old_string":"beta","new_string":"gamma"}
        ]});
        let preview = preview_change(&rt, "apply_patch", &patch);
        assert!(!preview.is_error, "{}", preview.output);
        assert_eq!(fs::read_to_string(&path).unwrap(), "alpha");
        assert!(!apply_patch(&rt, &patch, false).is_error);
        assert_eq!(fs::read_to_string(&path).unwrap(), "gamma");
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn checked_text_write_refuses_raced_existing_link_and_changed_content() {
        let dir = temp_dir("checked-write");
        let path = dir.join("x");
        fs::write(&path, "original").unwrap();
        let concurrent = fs::File::open(&path).unwrap();
        concurrent.try_lock().unwrap();
        assert!(checked_write_text(&path, Some("original"), "raced").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        drop(concurrent);
        assert!(checked_write_text(&path, None, "new").is_err());
        assert!(checked_write_text(&path, Some("stale"), "new").is_err());
        let link = dir.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(checked_write_text(&link, Some("original"), "new").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        checked_write_text(&path, Some("original"), "updated").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "updated");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_file_image_is_scoped_and_keeps_bytes_out_of_text() {
        let dir = temp_dir("image-tool");
        let project = dir.join("project");
        fs::create_dir(&project).unwrap();
        let rt = runtime(&project);
        let path = project.join("a].PNG");
        let read = || read_file(&rt, &json!({"path":"a].PNG"}));
        fs::write(&path, b"invalid").unwrap();
        assert!(read().is_error);
        fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        let result = read();
        assert!(
            matches!(result.image,Some(accordcode_domain::ContentBlock::Image{data,..}) if data=="iVBORw0KGgo=")
        );
        assert!(!result.output.contains("iVBOR"));
        let outside = dir.join("outside.png");
        fs::rename(&path, &outside).unwrap();
        std::os::unix::fs::symlink(outside, path).unwrap();
        assert!(read().is_error);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_file_pdf_page() {
        let dir = temp_dir("pdf");
        let rt = runtime(&dir);
        let path = dir.join("demo.PDF");
        fs::write(&path, "broken").unwrap();
        let read = |input| read_file(&rt, &input);
        assert!(
            read(json!({"path":"demo.PDF","page":0}))
                .output
                .contains("positive")
        );
        assert!(read(json!({"path":"demo.PDF"})).is_error);
        for end in [json!(0), json!(1), json!(102), json!(2.5), json!(null)] {
            let invalid = read(json!({"path":"demo.PDF","page":2,"end_page":end}));
            assert!(invalid.is_error, "{}", invalid.output);
        }
        if Path::new("/usr/bin/pdftotext").exists() {
            let mut pdf = String::from("%PDF-1.4\n");
            let mut offsets = Vec::new();
            for body in [
                "<< /Type /Catalog /Pages 2 0 R >>",
                "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 300] /Resources << /Font << /F 5 0 R >> >> >>",
                "<< /Type /Page /Parent 2 0 R >>",
                "<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>",
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
                "<< /Length 35 >>\nstream\nBT /F 12 Tf 10 50 Td (hello) Tj ET\nendstream",
            ] {
                offsets.push(pdf.len());
                pdf.push_str(&format!("{} 0 obj\n{body}\nendobj\n", offsets.len()));
            }
            let xref = pdf.len();
            pdf.push_str("xref\n0 7\n0000000000 65535 f \n");
            for offset in offsets {
                pdf.push_str(&format!("{offset:010} 00000 n \n"));
            }
            pdf.push_str(&format!(
                "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
            ));
            fs::write(path, pdf).unwrap();
            assert!(
                read(json!({"path":"demo.PDF"}))
                    .output
                    .contains("no extractable")
            );
            let second = read(json!({"path":"demo.PDF","page":2}));
            assert!(second.output.contains("1 | hello"), "{}", second.output);
            let both = read(json!({"path":"demo.PDF","end_page":2}));
            assert!(
                both.output.contains("pages 1-2") && both.output.contains("hello"),
                "{}",
                both.output
            );
            assert!(read(json!({"path":"demo.PDF","page":3})).is_error);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_file_pages_and_reports_actual_end() {
        let dir = temp_dir("pages");
        let rt = runtime(&dir);
        let path = dir.join("a.txt");
        fs::write(&path, "hello\n".repeat(205)).unwrap();
        let read = |input| read_file(&rt, &input).output;
        let page = read(json!({"path":"a.txt"}));
        assert!(page.contains("lines 1-200 of 205"));
        assert!(page.ends_with("start_line=201\n"));
        assert!(read(json!({"path":"a.txt","start_line":201})).contains("lines 201-205"));
        assert!(read(json!({"path":"a.txt","end_line":205})).contains("lines 1-205"));
        fs::write(&path, format!("{}\n", "x".repeat(40000)).repeat(2)).unwrap();
        let limited = read(json!({"path":"a.txt","end_line":2}));
        assert!(limited.contains("lines 1-1 of 2"));
        assert!(limited.ends_with("start_line=2\n"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn strict_terminal_schema_validates_before_approval() {
        for invalid in [
            json!({"command": "pwd", "unknown": true}),
            json!({"job_id": 1000001, "action": "read", "text": "pwd"}),
            json!({"job_id": 1000001, "action": "write"}),
            json!({"job_id": 1000001, "action": "write", "text": "pwd", "tty": true}),
            json!({"interactive": true, "tty": false}),
            json!({"interactive": true, "background": true}),
            json!({"timeout_ms": 1000}),
        ] {
            assert!(validate_data_tool("bash", &invalid).is_err(), "{invalid}");
        }
        for valid in [
            json!({"command": "pwd", "tty": false}),
            json!({"interactive": true}),
            json!({"job_id": 1000001, "action": "write", "text": "pwd\n"}),
            json!({"job_id": 1000001, "action": "read"}),
        ] {
            assert!(validate_data_tool("bash", &valid).is_ok(), "{valid}");
        }
    }

    #[tokio::test]
    async fn strict_data_tools_pagination_and_ambiguous_edits() {
        let dir = temp_dir("strict-data-tools");
        let rt = runtime(&dir);
        let token = Cancellation::default();
        let config = AppConfig::default();
        fs::write(dir.join("text.txt"), "first\nrepeat\nrepeat\nlast").unwrap();
        fs::write(dir.join("binary.txt"), b"hello\0world").unwrap();
        let read = execute(
            &rt,
            "read_file",
            &json!({"path":"text.txt","offset":2,"limit":2}),
            &token,
            &config,
        )
        .await;
        assert!(!read.is_error, "{}", read.output);
        assert!(read.output.contains("lines 2-3 of 4"));
        assert!(read.output.contains("offset=4"));
        let binary = execute(
            &rt,
            "read_file",
            &json!({"path":"binary.txt"}),
            &token,
            &config,
        )
        .await;
        assert!(binary.is_error);
        for input in [
            json!({"path":"text.txt","offset":0}),
            json!({"path":"text.txt","limit":2001}),
            json!({"path":"text.txt","offset":1,"start_line":1}),
            json!({"path":"text.txt","unexpected":true}),
        ] {
            assert!(
                execute(&rt, "read_file", &input, &token, &config)
                    .await
                    .is_error
            );
        }
        let original = fs::read_to_string(dir.join("text.txt")).unwrap();
        let edit = execute(
            &rt,
            "edit_file",
            &json!({"path":"text.txt","old_string":"repeat","new_string":"replacement"}),
            &token,
            &config,
        )
        .await;
        assert!(edit.is_error && edit.output.contains("ambiguous"));
        assert_eq!(fs::read_to_string(dir.join("text.txt")).unwrap(), original);
        let edit = execute(
            &rt,
            "edit_file",
            &json!({"path":"text.txt","oldString":"last","newString":"end"}),
            &token,
            &config,
        )
        .await;
        assert!(!edit.is_error, "{}", edit.output);
        let diff = edit.diff.unwrap();
        assert!(diff.contains("-last\n\\ No newline at end of file\n"));
        assert!(diff.contains("+end\n\\ No newline at end of file\n"));
        let invalid = execute(
            &rt,
            "todo_write",
            &json!({"todos":[{"content":"task","status":"typo"}]}),
            &token,
            &config,
        )
        .await;
        assert!(invalid.is_error);
        assert!(rt.todos.lock().unwrap().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn search_ignores_gitignore_secrets_and_symlinks_with_native_and_rg() {
        let dir = temp_dir("search-policy");
        let outside = temp_dir("search-outside");
        fs::write(outside.join("remote.txt"), "needle outside").unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("node_modules")).unwrap();
        fs::create_dir_all(dir.join("secrets")).unwrap();
        fs::write(dir.join(".gitignore"), "ignored.txt\n").unwrap();
        fs::write(dir.join("src/file.txt"), "needle visible").unwrap();
        fs::write(dir.join("ignored.txt"), "needle ignored").unwrap();
        fs::write(dir.join(".env"), "needle token").unwrap();
        fs::write(dir.join("node_modules/dependency.txt"), "needle generated").unwrap();
        fs::write(dir.join("secrets/secret.txt"), "needle private").unwrap();
        std::os::unix::fs::symlink(outside.clone(), dir.join("src/outside")).unwrap();
        let mut rt = runtime(&dir);
        let token = Cancellation::default();
        let config = AppConfig::default();
        for restricted in [false, true] {
            rt.access.sandbox = if restricted {
                Some(Sandbox::ReadOnly)
            } else {
                None
            };
            let grep = execute(&rt, "grep", &json!({"pattern":"needle"}), &token, &config).await;
            assert!(!grep.is_error, "{}", grep.output);
            assert!(
                grep.output.contains("src/file.txt:1:needle visible"),
                "{}",
                grep.output
            );
            let listing = execute(&rt, "list", &json!({"depth":3}), &token, &config).await;
            assert!(
                listing.output.contains("src/file.txt"),
                "{}",
                listing.output
            );
            let glob = execute(&rt, "glob", &json!({"pattern":"**/*.txt"}), &token, &config).await;
            assert!(glob.output.contains("src/file.txt"), "{}", glob.output);
            for result in [grep.output, listing.output, glob.output] {
                for hidden in ["ignored.txt", ".env", "node_modules", "secrets", "outside"] {
                    assert!(!result.contains(hidden), "{result}");
                }
            }
        }
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn read_file_ranges_edit_exact_and_miss_report() {
        let dir = temp_dir("edit");
        fs::write(
            dir.join("a.txt"),
            "line1\nline2\nline3\nfn f() {\n    let value = 1;\n}\n",
        )
        .unwrap();
        let rt = runtime(&dir);
        let read = read_file(
            &rt,
            &json!({"path": "a.txt", "start_line": 2, "end_line": 3}),
        );
        assert!(!read.is_error);
        assert!(read.output.contains("line2"));
        assert!(read.output.contains("line3"));
        assert!(!read.output.contains("line1"));

        let before = fs::read_to_string(dir.join("a.txt")).unwrap();
        let preview = preview_edit(
            &rt,
            &json!({"path": "a.txt", "old_string": "line2", "new_string": "LINE2"}),
        );
        assert!(preview.diff.unwrap().contains("+LINE2"));
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), before);

        let exact = edit_file(
            &rt,
            &json!({"path": "a.txt", "old_string": "line2", "new_string": "LINE2"}),
        );
        assert!(!exact.is_error);
        assert!(
            fs::read_to_string(dir.join("a.txt"))
                .unwrap()
                .contains("LINE2")
        );

        let fuzzy = edit_file(
            &rt,
            &json!({
                "path": "a.txt",
                "old_string": "let   value = 1;",
                "new_string": "let value = 2;\n    let other = 3;"
            }),
        );
        assert!(fuzzy.is_error, "whitespace-only fuzzy edit should fail");
        assert!(
            fs::read_to_string(dir.join("a.txt"))
                .unwrap()
                .contains("let value = 1;")
        );
        let exact = edit_file(
            &rt,
            &json!({"path":"a.txt","oldString":"let value = 1;","newString":"let value = 2;\n    let other = 3;"}),
        );
        assert!(!exact.is_error, "{}", exact.output);
        let updated = fs::read_to_string(dir.join("a.txt")).unwrap();
        assert!(updated.contains("let value = 2;"));
        assert!(updated.contains("let other = 3;"));

        let miss = edit_file(
            &rt,
            &json!({"path": "a.txt", "old_string": "this text is absent", "new_string": "x"}),
        );
        assert!(miss.is_error);
        assert!(miss.output.contains("I searched for"));
        assert!(miss.output.contains("this text is absent"));
        assert!(miss.output.contains("Current file excerpt"));
        assert!(miss.output.contains("line1"));
    }

    #[test]
    fn edit_file_creates_new_file_and_requires_empty_old_string_for_creation() {
        let dir = temp_dir("edit-create");
        let rt = runtime(&dir);
        let created = edit_file(
            &rt,
            &json!({"path": "nested/created.txt", "old_string": "", "new_string": "hello\n"}),
        );
        assert!(!created.is_error, "{}", created.output);
        assert!(created.output.contains("created"));
        assert_eq!(
            fs::read_to_string(dir.join("nested/created.txt")).unwrap(),
            "hello\n"
        );
        assert_eq!(created.files_changed, vec!["nested/created.txt"]);
        assert!(created.diff.unwrap().contains("+hello"));

        let missing = edit_file(
            &rt,
            &json!({"path": "missing.txt", "old_string": "old", "new_string": "new"}),
        );
        assert!(missing.is_error);
        assert!(missing.output.contains("does not exist"));

        let empty_existing = edit_file(
            &rt,
            &json!({"path": "nested/created.txt", "old_string": "", "new_string": "x"}),
        );
        assert!(empty_existing.is_error);
        assert!(empty_existing.output.contains("non-empty old_string"));
    }

    #[test]
    fn write_delete_and_move_file_operations() {
        let dir = temp_dir("file-ops");
        let rt = runtime(&dir);

        let created = write_file(&rt, &json!({"path": "src/a.txt", "content": "one\n"}));
        assert!(!created.is_error, "{}", created.output);
        assert!(created.output.contains("created"));
        assert_eq!(fs::read_to_string(dir.join("src/a.txt")).unwrap(), "one\n");

        let refused = write_file(&rt, &json!({"path": "src/a.txt", "content": "two\n"}));
        assert!(refused.is_error);
        assert!(refused.output.contains("already exists"));
        assert_eq!(fs::read_to_string(dir.join("src/a.txt")).unwrap(), "one\n");

        let preview = preview_change(
            &rt,
            "write_file",
            &json!({"path": "src/a.txt", "content": "two\n", "overwrite": true}),
        );
        assert!(preview.diff.unwrap().contains("+two"));
        assert_eq!(fs::read_to_string(dir.join("src/a.txt")).unwrap(), "one\n");

        let overwritten = write_file(
            &rt,
            &json!({"path": "src/a.txt", "content": "two\n", "overwrite": true}),
        );
        assert!(!overwritten.is_error, "{}", overwritten.output);
        assert!(overwritten.output.contains("overwrote"));
        assert_eq!(fs::read_to_string(dir.join("src/a.txt")).unwrap(), "two\n");

        let moved = move_file(&rt, &json!({"from": "src/a.txt", "to": "dst/b.txt"}));
        assert!(!moved.is_error, "{}", moved.output);
        assert!(!dir.join("src/a.txt").exists());
        assert_eq!(fs::read_to_string(dir.join("dst/b.txt")).unwrap(), "two\n");

        fs::write(dir.join("dst/c.txt"), "keep").unwrap();
        let collision = move_file(&rt, &json!({"from": "src/none", "to": "dst/c.txt"}));
        assert!(collision.is_error);
        fs::write(dir.join("dst/d.txt"), "source").unwrap();
        let collision = move_file(&rt, &json!({"from": "dst/d.txt", "to": "dst/c.txt"}));
        assert!(collision.is_error);
        assert!(collision.output.contains("already exists"));
        assert_eq!(fs::read_to_string(dir.join("dst/c.txt")).unwrap(), "keep");
        let replaced = move_file(
            &rt,
            &json!({"from": "dst/d.txt", "to": "dst/c.txt", "overwrite": true}),
        );
        assert!(!replaced.is_error, "{}", replaced.output);
        assert_eq!(fs::read_to_string(dir.join("dst/c.txt")).unwrap(), "source");

        let deleted = delete_file(&rt, &json!({"path": "dst/b.txt"}));
        assert!(!deleted.is_error, "{}", deleted.output);
        assert!(!dir.join("dst/b.txt").exists());
        assert!(deleted.diff.unwrap().contains("-two"));

        let directory = delete_file(&rt, &json!({"path": "dst"}));
        assert!(directory.is_error);
        assert!(dir.join("dst").is_dir());
    }

    #[test]
    fn write_tools_reject_escapes_symlinks_and_traversal() {
        let dir = temp_dir("write-boundary");
        let outside = temp_dir("write-outside");
        fs::write(outside.join("secret"), "original").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
        let rt = runtime(&dir);

        for outcome in [
            write_file(
                &rt,
                &json!({"path": "link/new.txt", "content": "x", "overwrite": true}),
            ),
            write_file(&rt, &json!({"path": "../escape.txt", "content": "x"})),
            write_file(
                &rt,
                &json!({"path": outside.join("secret"), "content": "x", "overwrite": true}),
            ),
            delete_file(&rt, &json!({"path": "../escape.txt"})),
            move_file(&rt, &json!({"from": "a", "to": "../escape.txt"})),
            edit_file(
                &rt,
                &json!({"path": "link/created.txt", "old_string": "", "new_string": "x"}),
            ),
        ] {
            assert!(outcome.is_error, "{}", outcome.output);
        }
        assert_eq!(
            fs::read_to_string(outside.join("secret")).unwrap(),
            "original"
        );
        assert!(!outside.join("new.txt").exists());
        assert!(!dir.join("escape.txt").exists());
    }

    #[tokio::test]
    async fn glob_grep_todo_and_read_only_mode() {
        let dir = temp_dir("glob");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/main.rs"), "fn main() {}\n// needle here\n").unwrap();
        fs::write(dir.join("README.md"), "Needle docs\n").unwrap();
        let rt = runtime(&dir);
        let listing = glob(
            &rt,
            &json!({"pattern": "**/*.rs"}),
            &Cancellation::default(),
        );
        assert!(!listing.is_error);
        assert_eq!(listing.output.trim(), "src/main.rs");
        let grep_result = grep(&rt, &json!({"pattern": "needle"}), &Cancellation::default());
        assert!(grep_result.output.contains("src/main.rs:2:"));
        assert!(!grep_result.output.contains("README.md"));
        let limited = grep(
            &rt,
            &json!({"pattern": "needle", "case_sensitive": false, "max_results": 1}),
            &Cancellation::default(),
        );
        assert!(limited.output.contains("Results limited to 1"));
        let exact_limit = grep(
            &rt,
            &json!({"pattern": "needle", "max_results": 1}),
            &Cancellation::default(),
        );
        assert!(!exact_limit.output.contains("Results limited"));
        let missing = grep(
            &rt,
            &json!({"pattern": "needle", "path": "missing"}),
            &Cancellation::default(),
        );
        assert!(missing.is_error);
        assert!(missing.output.contains("Search path does not exist"));
        let filtered = grep(
            &rt,
            &json!({"pattern": "needle", "glob": "src/*.rs"}),
            &Cancellation::default(),
        );
        assert!(filtered.output.contains("src/main.rs:2:"));
        let insensitive = grep(
            &rt,
            &json!({"pattern": "needle", "case_sensitive": false}),
            &Cancellation::default(),
        );
        assert!(insensitive.output.contains("README.md:1:"));

        let rt = runtime(&dir);
        let todo = todo_write(
            &rt,
            &json!({"todos": [{"content": "task", "status": "in_progress"}]}),
        );
        assert!(todo.output.contains("task"));
        assert_eq!(rt.todos.lock().unwrap().len(), 1);

        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::write(dir.join("nested/b.txt"), "untouched").unwrap();
        let mut rt = runtime(&dir);
        rt.read_only = true;
        let outcome = execute(
            &rt,
            "edit_file",
            &json!({"path": "nested/b.txt", "old_string": "untouched", "new_string": "changed"}),
            &Cancellation::default(),
            &AppConfig::default(),
        )
        .await;
        assert!(outcome.is_error);
        assert!(outcome.output.contains("Plan mode"));
        assert_eq!(
            fs::read_to_string(dir.join("nested/b.txt")).unwrap(),
            "untouched"
        );
        for (tool, input) in [
            ("write_file", json!({"path": "new.txt", "content": "x"})),
            ("delete_file", json!({"path": "nested/b.txt"})),
            (
                "move_file",
                json!({"from": "nested/b.txt", "to": "nested/c.txt"}),
            ),
        ] {
            let outcome = execute(
                &rt,
                tool,
                &input,
                &Cancellation::default(),
                &AppConfig::default(),
            )
            .await;
            assert!(outcome.is_error, "{tool}");
            assert!(outcome.output.contains("Plan mode"), "{tool}");
        }
        assert!(!dir.join("new.txt").exists());
        assert!(dir.join("nested/b.txt").exists());
        assert!(!dir.join("nested/c.txt").exists());
    }

    #[tokio::test]
    async fn bash_background_stops_when_turn_ends() {
        let dir = temp_dir("bg-drop");
        let rt = runtime(&dir);
        let token = Cancellation::default();
        let start = json!({"command":"touch started; sleep 0.4; touch leaked","background":true});
        let action = json!({"job_id":1,"action":"status"});
        let rule = permission_pattern("bash", &action);
        assert!(rule_matches(&rule, "bash", &action));
        assert!(!rule_matches(&rule, "bash", &start));
        let config = AppConfig::default();
        assert!(!execute(&rt, "bash", &start, &token, &config).await.is_error);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !dir.join("started").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            execute(&rt, "bash", &action, &token, &config).await.output,
            "running"
        );
        drop(rt);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!dir.join("leaked").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn bash_background_is_turn_local_and_collects_once() {
        let dir = temp_dir("bg");
        let mut rt = runtime(&dir);
        let config = AppConfig::default();
        let token = Cancellation::default();
        let start = json!({"command":"printf ready; exit 7","background":true});
        let wait = json!({"job_id":1,"action":"wait"});
        rt.read_only = true;
        assert!(execute(&rt, "bash", &start, &token, &config).await.is_error);
        rt.read_only = false;
        assert!(
            execute(&rt, "bash", &start, &token, &config)
                .await
                .output
                .contains("job_id=1")
        );
        assert!(
            execute(&runtime(&dir), "bash", &wait, &token, &config)
                .await
                .is_error
        );
        let result = execute(&rt, "bash", &wait, &token, &config).await;
        assert!(
            result.is_error
                && result.output.contains("ready")
                && result.output.contains("exit code 7"),
            "{}",
            result.output
        );
        assert!(execute(&rt, "bash", &wait, &token, &config).await.is_error);
        let slow = json!({"command":"sleep 10","background":true});
        assert!(!execute(&rt, "bash", &slow, &token, &config).await.is_error);
        let stop = json!({"job_id":2,"action":"cancel"});
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            execute(&rt, "bash", &stop, &token, &config),
        )
        .await
        .unwrap();
        assert!(result.output.contains("cancelled"), "{}", result.output);
    }

    #[tokio::test]
    async fn bash_truncates_and_cancellation_kills_process_group() {
        let dir = temp_dir("bash");
        let rt = runtime(&dir);
        let config = AppConfig::default();
        let outcome = execute(
            &rt,
            "bash",
            &json!({"command": "printf 'hello'; printf 'err' >&2; exit 0"}),
            &Cancellation::default(),
            &config,
        )
        .await;
        assert!(!outcome.is_error, "{}", outcome.output);
        assert!(outcome.output.contains("hello"));
        assert!(outcome.output.contains("err"));
        assert!(outcome.output.contains("[exit code 0]"));

        let cancellation = Cancellation::default();
        let canceller = cancellation.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            canceller.cancel();
        });
        let started = std::time::Instant::now();
        let outcome = execute(
            &rt,
            "bash",
            &json!({"command": "printf 'before cancel'; sleep 5; echo finished"}),
            &cancellation,
            &config,
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(outcome.is_error);
        assert!(outcome.output.contains("cancelled"));
        assert!(outcome.output.contains("before cancel"));
    }

    #[tokio::test]
    async fn bash_timeout_covers_inherited_output_pipes() {
        let dir = temp_dir("bash-background");
        let started = std::time::Instant::now();
        let outcome = execute(
            &runtime(&dir),
            "bash",
            &json!({"command": "printf 'before timeout'; sleep 5 &", "timeout_ms": 150}),
            &Cancellation::default(),
            &AppConfig::default(),
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(2));
        // The PID namespace kills background children when the shell exits.
        assert!(!outcome.is_error);
        assert!(outcome.output.contains("before timeout"));
    }

    #[tokio::test]
    async fn sandbox_checks_native_tools_and_additional_roots() {
        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let mut rt = runtime(project.path());
        rt.access.extra_dirs = vec![other.path().to_owned()];
        rt.access.prepare().unwrap();
        assert_eq!(rt.access.sandbox, Some(Sandbox::WorkspaceWrite));
        let token = Cancellation::default();
        let config = AppConfig::default();
        let path = other.path().join("notes");
        let write = json!({"path":path,"content":"shared"});
        assert!(!preview_change(&rt, "write_file", &write).is_error);
        assert!(
            !execute(&rt, "write_file", &write, &token, &config)
                .await
                .is_error
        );
        let read = json!({"path":path});
        assert!(read_file(&rt, &read).output.contains("shared"));
        let patch = json!({"edits":[{"path":path,"old_string":"shared","new_string":"updated"}]});
        assert!(!apply_patch(&rt, &patch, false).is_error);
        assert_eq!(fs::read_to_string(&path).unwrap(), "updated");
        let secret = outside.path().join("outside");
        fs::write(&secret, "never reveal").unwrap();
        std::os::unix::fs::symlink(outside.path(), project.path().join("link")).unwrap();
        for path in [secret.clone(), project.path().join("link/outside")] {
            let input = json!({"path":path,"pattern":"never","overwrite":true,"content":"bad"});
            for name in ["read_file", "glob", "grep", "write_file", "delete_file"] {
                let result = execute(&rt, name, &input, &token, &config).await;
                assert!(
                    result.is_error && !result.output.contains("never reveal"),
                    "{name}"
                );
            }
        }
        fs::hard_link(&secret, project.path().join("hard")).unwrap();
        assert!(
            write_file(
                &rt,
                &json!({"path":"hard","content":"bad","overwrite":true})
            )
            .is_error
        );
        assert_eq!(fs::read_to_string(&secret).unwrap(), "never reveal");
        rt.access.sandbox = Some(Sandbox::ReadOnly);
        rt.access.no_network = true;
        for name in [
            "bash",
            "web_search",
            "web_fetch",
            "apply_patch",
            "move_file",
            "write_file",
            "edit_file",
            "delete_file",
        ] {
            let result = execute(&rt, name, &write, &token, &config).await;
            assert!(
                result.is_error && result.output.contains("disabled by"),
                "{name}"
            );
        }
        assert!(!read_file(&rt, &read).is_error);
    }

    #[tokio::test]
    async fn sandbox_isolates_shell_network_and_background_commands() {
        let project = tempfile::tempdir().unwrap();
        let extra = tempfile::tempdir().unwrap();
        let mut rt = runtime(project.path());
        rt.access.sandbox = Some(Sandbox::WorkspaceWrite);
        rt.access.extra_dirs.push(extra.path().to_path_buf());
        rt.access.no_network = true;
        let host_net = fs::read_link("/proc/self/ns/net").unwrap();
        let cmd = format!(
            "test ! -e /etc/passwd && test \"$HOME\" = /tmp && printf ok > '{}/out' && readlink /proc/self/ns/net",
            extra.path().display()
        );
        let cancel = Cancellation::default();
        let config = AppConfig::default();
        for background in [false, true] {
            let mut result = execute(
                &rt,
                "bash",
                &json!({"command":cmd,"background":background}),
                &cancel,
                &config,
            )
            .await;
            if background {
                assert!(!result.is_error, "{}", result.output);
                result = execute(
                    &rt,
                    "bash",
                    &json!({"job_id":1,"action":"wait"}),
                    &cancel,
                    &config,
                )
                .await;
            }
            assert!(!result.is_error, "{}", result.output);
            assert!(
                result.output.contains("net:[")
                    && !result.output.contains(host_net.to_str().unwrap()),
                "{}",
                result.output
            );
            assert_eq!(fs::read_to_string(extra.path().join("out")).unwrap(), "ok");
        }
    }

    #[tokio::test]
    async fn bash_workspace_mount_is_writable_and_neighbors_are_not() {
        let dir = temp_dir("sandbox-mount");
        let outside = temp_dir("sandbox-neighbor");
        fs::write(dir.join("input"), "source").unwrap();
        fs::write(outside.join("sentinel"), "original").unwrap();
        let command = format!(
            "cat input > output; printf changed > '{}'",
            outside.join("sentinel").display()
        );
        let outcome = execute(
            &runtime(&dir),
            "bash",
            &json!({"command":command}),
            &Cancellation::default(),
            &AppConfig::default(),
        )
        .await;
        assert!(outcome.is_error);
        assert_eq!(fs::read_to_string(dir.join("output")).unwrap(), "source");
        assert_eq!(
            fs::read_to_string(outside.join("sentinel")).unwrap(),
            "original"
        );
    }

    #[tokio::test]
    async fn bash_hides_host_runtime_sockets() {
        let dir = temp_dir("sandbox-sockets");
        let outcome = execute(&runtime(&dir), "bash", &json!({"command":"test -z \"$(find /run -mindepth 1 -print -quit)\" && test ! -S /var/run/docker.sock && printf isolated"}), &Cancellation::default(), &AppConfig::default()).await;
        assert!(!outcome.is_error, "{}", outcome.output);
        assert!(outcome.output.contains("isolated"));
    }

    #[test]
    fn lsp_supports_diagnostics_and_navigation() {
        let tool = definitions().into_iter().find(|t| t.name == "lsp").unwrap();
        assert_eq!(
            tool.input_schema["properties"]["action"]["enum"],
            json!(["diagnostics", "definition", "references"])
        );
    }

    #[test]
    fn rejects_system_workspace_roots() {
        for path in [
            "/",
            "/tmp",
            "/etc",
            "/lib",
            "/lib64",
            "/opt/project",
            "/root/project",
            "/usr/local",
        ] {
            assert!(!safe_workspace(Path::new(path)), "{path}");
        }
        assert!(safe_workspace(Path::new("/tmp/project")));
    }

    #[test]
    fn edit_rejects_escape_and_symlink() {
        let dir = temp_dir("edit-boundary");
        let outside = temp_dir("edit-outside");
        fs::write(outside.join("secret"), "original").unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), dir.join("link")).unwrap();
        for path in [outside.join("secret"), dir.join("link")] {
            let result = edit_file(
                &runtime(&dir),
                &json!({"path":path,"old_string":"original","new_string":"changed"}),
            );
            assert!(result.is_error);
        }
        assert_eq!(
            fs::read_to_string(outside.join("secret")).unwrap(),
            "original"
        );
    }

    #[test]
    fn destructive_command_detection_covers_deletion_and_safe_commands() {
        for safe in [
            "ls -la",
            "cargo test --quiet",
            "echo rm -rf build",
            "git status",
            "grep delete src/main.rs",
            "printf 'ok' > out.txt",
            "bash -c 'echo safe'",
        ] {
            assert!(!is_destructive_command(safe), "should be safe: {safe}");
        }
        for destructive in [
            "rm file.txt",
            "rm -rf build",
            "sudo rm -f /tmp/x",
            "FOO=1 rm x",
            "echo hi && rm -rf /tmp/x",
            "unlink file",
            "find . -name '*.tmp' -delete",
            "find . -exec rm {} ;",
            "git reset --hard HEAD",
            "git clean -fd",
            "git rm old.txt",
            "xargs rm -rf",
            "rsync -a --delete src/ dst/",
            "bash -lc 'rm -rf build'",
            "/bin/rm file",
            "mkfs.ext4 /dev/sdz",
        ] {
            assert!(
                is_destructive_command(destructive),
                "should be destructive: {destructive}"
            );
        }
    }
}

#[cfg(test)]
mod full_access_security_tests {
    use super::*;
    #[test]
    fn obvious_privilege_escalation_is_denied_before_approval() {
        for command in [
            "sudo -n id",
            "/usr/bin/doas true",
            "sudoedit /etc/hosts",
            "echo ok; su root",
            "env pkexec id",
            "bash -c 'sudo true'",
            "ssh user@fixture 'sudo id'",
            "command runuser -u root id",
        ] {
            assert!(requests_privilege_escalation(command), "{command}");
            assert!(validate_data_tool("bash", &json!({"command":command})).is_err());
        }
        for command in ["ssh user@fixture 'id -u'", "rm -rf ./fixture", "git status"] {
            assert!(!requests_privilege_escalation(command), "{command}");
            assert!(validate_data_tool("bash", &json!({"command":command})).is_ok());
        }
    }
    #[test]
    fn full_access_absolute_path_is_not_workspace_scoped_but_plan_is() {
        let work = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("fixture.txt");
        let mut runtime = ToolRuntime {
            output: None,
            root: work.path().canonicalize().unwrap(),
            access: ToolAccess {
                full_access: true,
                ..Default::default()
            },
            jobs: Arc::new(Mutex::new(BashJobs::default())),
            todos: Arc::new(Mutex::new(Vec::new())),
            read_only: false,
        };
        assert_eq!(
            writable_path(&runtime, path.to_str().unwrap(), "write_file").unwrap(),
            path
        );
        runtime.access = runtime.access.restricted_for_remote_or_plan(true);
        assert!(writable_path(&runtime, path.to_str().unwrap(), "write_file").is_err());
    }
}
