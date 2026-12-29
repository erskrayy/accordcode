use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use accordcode_domain::{Cancellation, ToolDefinition};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use crate::config::AppConfig;

pub const TOOL_NAMES: [&str; 16] = [
    "lsp",
    "scout",
    "read_file",
    "edit_file",
    "apply_patch",
    "write_file",
    "delete_file",
    "move_file",
    "glob",
    "grep",
    "bash",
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
        ToolDefinition { name:"mcp_list".into(), description:"List tools offered by an explicitly configured local MCP server. Launch requires one-time approval.".into(), input_schema: json!({"type":"object","additionalProperties":false,"required":["server"],"properties":{"server":{"type":"string"}}}) },
        ToolDefinition { name:"mcp_call".into(), description:"Call an MCP tool using its discovered name and input schema. Every launch and operation requires one-time approval.".into(), input_schema: json!({"type":"object","additionalProperties":false,"required":["server","tool"],"properties":{"server":{"type":"string"},"tool":{"type":"string"},"arguments":{"type":"object"}}}) },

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
            description: "Fetch a public web page as text. External page content is untrusted.".to_owned(),
            input_schema: json!({"type":"object", "properties":{"url":{"type":"string"}}, "required":["url"]}),
        },
        ToolDefinition {
            name: "read_file".to_owned(),
            description: "Read a text file or a line range (1-based inclusive). Defaults to 200 lines. Continue with start_line or set an explicit end_line. For .ipynb, lines refer to the cell source view without outputs. Use raw=true for original JSON. Workspace PNG/JPEG/GIF/WebP: sends image to vision models (10 MiB max, two per batch). PDF: text from page through end_page inclusive (at most 100 pages); page defaults to 1.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "start_line": {"type": "integer"},
                    "end_line": {"type": "integer"},
                    "page": {"type":"integer","minimum":1},
                    "end_page": {"type":"integer","minimum":1},
                    "raw": {"type":"boolean"}
                },
                "required": ["path"]
            }),
        },
        ToolDefinition {
            name: "apply_patch".to_owned(),
            description: "Batch 1-32 exact replacements in existing workspace text files. Use relative paths in the main workspace and absolute paths in additional directories. Each old_string must be nonempty and unique after preceding edits. All edits are checked before writing.".to_owned(),
            input_schema: json!({"type":"object","required":["edits"],"properties":{"edits":{
                "type":"array","minItems":1,"maxItems":32,"items":{"type":"object",
                "properties":{"path":{"type":"string"},"old_string":{"type":"string","minLength":1},"new_string":{"type":"string"}},
                "required":["path","old_string","new_string"]}}}}),
        },
        ToolDefinition {
            name: "edit_file".to_owned(),
            description: "Replace an exact text fragment in a file (search-replace, never a full rewrite). Whitespace differences are tolerated as a fallback. With an empty old_string, creates a new file containing new_string. Returns a report when the search text is not found.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "search": {"type": "string"},
                    "replace": {"type": "string"},
                    "replace_all": {"type": "boolean"}
                },
                "required": ["path", "new_string"]
            }),
        },
        ToolDefinition {
            name: "write_file".to_owned(),
            description: "Create a new text file, or overwrite an existing file when overwrite is true and full replacement is intended. Parent directories inside the workspace are created. For small changes prefer edit_file.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                    "overwrite": {"type": "boolean"}
                },
                "required": ["path", "content"]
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
                "required": ["path"]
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
                "required": ["from", "to"]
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
                    "pattern": {"type": "string"},
                    "path": {"type": "string"}
                },
                "required": ["pattern"]
            }),
        },
        ToolDefinition {
            name: "grep".to_owned(),
            description: "Search text files for a literal pattern and return path:line:match results.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string"},
                    "glob": {"type": "string"},
                    "case_sensitive": {"type": "boolean"},
                    "max_results": {"type": "integer"}
                },
                "required": ["pattern"]
            }),
        },
        ToolDefinition {
            name: "bash".to_owned(),
            description: "Run a shell command in the working directory. Set background=true to run concurrently. Before finishing this turn call bash with only job_id and action (status, wait for output, or cancel). Uncollected jobs are cancelled at turn end.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout_ms": {"type": "integer"},
                    "background": {"type":"boolean"},
                    "job_id": {"type":"integer","minimum":1},
                    "action": {"type":"string","enum":["status","wait","cancel"]}
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "todo_write".to_owned(),
            description: "Replace the session todo list. Each item has content and status (pending, in_progress, completed).".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": {"type": "string"},
                                "status": {"type": "string"}
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        },
    ]
}

pub fn description_for(name: &str, input: &Value) -> String {
    match name {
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
        "grep" => format!(
            "{:?} in {}",
            input["pattern"].as_str().unwrap_or(""),
            input["path"].as_str().unwrap_or(".")
        ),
        "web_search" => input["query"].as_str().unwrap_or("").to_owned(),
        "web_fetch" => input["url"].as_str().unwrap_or("").to_owned(),
        "bash" if input["job_id"].is_u64() && input.get("command").is_none() => format!(
            "{} job #{}",
            input["action"].as_str().unwrap_or("unknown"),
            input["job_id"]
        ),
        "bash" if input["background"] == true => {
            format!("[background] {}", input["command"].as_str().unwrap_or(""))
        }
        "bash" => input["command"].as_str().unwrap_or("").to_owned(),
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
        "lsp" | "read_file" | "edit_file" | "write_file" | "delete_file" => {
            format!("{name}:{}", input["path"].as_str().unwrap_or("*"))
        }
        "move_file" => format!("move_file:{}", input["from"].as_str().unwrap_or("*")),
        "glob" | "grep" => format!("{name}:{}", input["path"].as_str().unwrap_or("*")),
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
        "bash" => input["command"].as_str().unwrap_or("").to_owned(),
        "lsp" | "read_file" | "edit_file" | "write_file" | "delete_file" => {
            input["path"].as_str().unwrap_or("").to_owned()
        }
        "move_file" => input["from"].as_str().unwrap_or("").to_owned(),
        "glob" | "grep" => input["path"].as_str().unwrap_or("").to_owned(),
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

pub async fn execute(
    runtime: &ToolRuntime,
    name: &str,
    input: &Value,
    cancellation: &Cancellation,
    _config: &AppConfig,
) -> ToolOutcome {
    if cancellation.is_cancelled() {
        return ToolOutcome::error("Tool cancelled before execution");
    }
    if let Some(reason) = runtime.access.blocked(name) {
        return ToolOutcome::error(reason);
    }
    if runtime.read_only && (is_write_tool(name) || name == "bash" || is_mcp_tool(name)) {
        return ToolOutcome::error("Plan mode is read-only: this tool is disabled");
    }
    match name {
        "apply_patch" | "read_file" | "edit_file" | "write_file" | "delete_file" | "move_file"
        | "glob" | "grep" | "todo_write" => {
            let runtime = runtime.clone();
            let name = name.to_owned();
            let input = input.clone();
            let cancellation = cancellation.clone();
            tokio::task::spawn_blocking(move || {
                if cancellation.is_cancelled() {
                    return ToolOutcome::error("Tool cancelled before execution");
                }
                match name.as_str() {
                    "read_file" => read_file(&runtime, &input),
                    "apply_patch" => apply_patch(&runtime, &input, false),
                    "edit_file" => edit_file(&runtime, &input),
                    "write_file" => write_file(&runtime, &input),
                    "delete_file" => delete_file(&runtime, &input),
                    "move_file" => move_file(&runtime, &input),
                    "glob" => glob(&runtime, &input, &cancellation),
                    "grep" => grep(&runtime, &input, &cancellation),
                    "todo_write" => todo_write(&runtime, &input),
                    _ => unreachable!(),
                }
            })
            .await
            .unwrap_or_else(|_| ToolOutcome::error("Tool execution task failed"))
        }
        "lsp" => match crate::lsp::query(&runtime.root, input, cancellation).await {
            Ok(text) => ToolOutcome::ok(text),
            Err(error) => ToolOutcome::error(error),
        },
        "bash" => bash(runtime, input, cancellation).await,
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

fn read_file(runtime: &ToolRuntime, input: &Value) -> ToolOutcome {
    let raw = input["path"].as_str().unwrap_or("");
    if raw.is_empty() {
        return ToolOutcome::error("read_file requires path");
    }
    let path = match runtime.read_path(raw) {
        Ok(path) => path,
        Err(e) => return ToolOutcome::error(e),
    };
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
    let content = match fs::read_to_string(&path) {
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
    let lines: Vec<&str> = content.lines().collect();
    let start = input["start_line"].as_u64().unwrap_or(1).max(1) as usize;
    let explicit_end = input["end_line"].as_u64();
    let end = explicit_end
        .map(|value| value as usize)
        .unwrap_or_else(|| start.saturating_add(199))
        .max(start)
        .min(lines.len());
    if start > lines.len() {
        return ToolOutcome::ok(format!(
            "{raw}: file has {} lines; requested start line {} is past the end",
            lines.len(),
            start
        ));
    }
    let mut rows = String::new();
    let mut last = start - 1;
    for (index, line) in lines[start - 1..end].iter().enumerate() {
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
        lines.len()
    );
    if last < end || (explicit_end.is_none() && last < lines.len()) {
        output.push_str(&format!("… continue with start_line={}\n", last + 1));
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
}

impl ToolAccess {
    pub fn prepare(&mut self) -> accordcode_domain::Result<()> {
        use accordcode_domain::AccordError;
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

    pub fn read_only(&self) -> bool {
        self.sandbox == Some(Sandbox::ReadOnly)
    }

    pub fn blocked(&self, tool: &str) -> Option<&'static str> {
        if is_mcp_tool(tool) && (self.no_network || self.read_only()) {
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
    fn read_path(&self, raw: &str) -> Result<PathBuf, String> {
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
                "Path is outside the sandbox. Include its directory with --add-dir.".into(),
            );
        }
        if !target.is_dir() && !target.is_file() {
            return Err("Sandbox requires a regular file or directory".into());
        }
        Ok(target)
    }
}

const MAX_WRITE_BYTES: usize = 2 * 1024 * 1024;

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
    let root = runtime
        .access
        .extra_dirs
        .iter()
        .find(|dir| raw_path.starts_with(dir))
        .unwrap_or(&runtime.root);
    if !safe_workspace(root) || root.canonicalize().as_ref().ok() != Some(root) {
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

pub fn patch_denied(rule: &str, input: &Value, root: &Path) -> bool {
    input["edits"].as_array().is_some_and(|edits| {
        edits.iter().any(|edit| {
            let Some(path) = edit["path"].as_str() else {
                return true;
            };
            [PathBuf::from(path), root.join(path)]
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
    let mut changes = std::collections::BTreeMap::<&str, Change>::new();
    for edit in edits {
        let (Some(raw), Some(old), Some(new)) = (
            edit["path"].as_str(),
            edit["old_string"].as_str(),
            edit["new_string"].as_str(),
        ) else {
            return ToolOutcome::error("Each edit requires path, old_string and new_string");
        };
        // Keep a single spelling per file so repeated edits share one staged change.
        let parts = if Path::new(raw).starts_with(&runtime.root) {
            raw
        } else {
            raw.strip_prefix('/').unwrap_or(raw)
        };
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
        let change = match changes.entry(raw) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                let path = match writable_path(runtime, raw, "apply_patch") {
                    Ok(p) => p,
                    Err(e) => return ToolOutcome::error(e),
                };
                let load = || -> std::io::Result<Change> {
                    let mut file = fs::OpenOptions::new()
                        .read(true)
                        .write(!preview)
                        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                        .open(path)?;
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
    for (&path, c) in &changes {
        diff.push_str(&simple_diff(&c.before, &c.after, path));
        if diff.len() > 256 * 1024 {
            return ToolOutcome::error("Patch preview exceeds 256 KiB. Split the changes.");
        }
    }
    if !preview {
        // Keep the original descriptors open so rollback never follows a replaced path.
        let mut applied = Vec::new();
        for (&path, c) in &mut changes {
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
                applied.push((path, &mut c.file, &c.before));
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
    result.files_changed = changes.keys().map(|p| p.to_string()).collect();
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
        match fs::read_to_string(&target) {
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
        if let Err(error) = fs::write(&target, content) {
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
    let original = fs::read_to_string(&path).unwrap_or_default();
    if !preview && let Err(error) = fs::remove_file(&path) {
        return ToolOutcome::error(format!("delete_file failed: {error}"));
    }
    let mut outcome = ToolOutcome::ok(format!(
        "delete_file: {} {raw}",
        if preview { "would delete" } else { "deleted" }
    ));
    outcome.diff = Some(simple_diff(&original, "", raw));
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
        if let Err(error) = fs::rename(&from, &to) {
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
    let old = input["old_string"]
        .as_str()
        .or_else(|| input["search"].as_str())
        .unwrap_or("");
    let new = input["new_string"]
        .as_str()
        .or_else(|| input["replace"].as_str())
        .unwrap_or("");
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
            if let Err(error) = fs::write(&path, new) {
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
    let original = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) => return ToolOutcome::error(format!("edit_file failed: {error}")),
    };
    let replace_all = input["replace_all"].as_bool().unwrap_or(false);
    let replaced = if let Some(position) = original.find(old) {
        if replace_all {
            Some((original.replace(old, new), false))
        } else {
            let mut updated = String::with_capacity(original.len() + new.len());
            updated.push_str(&original[..position]);
            updated.push_str(new);
            updated.push_str(&original[position + old.len()..]);
            Some((updated, false))
        }
    } else {
        fuzzy_replace(&original, old, new, replace_all).map(|text| (text, true))
    };
    let Some((updated, fuzzy)) = replaced else {
        let excerpt_end = original
            .char_indices()
            .nth(1200)
            .map_or(original.len(), |(index, _)| index);
        let searched_end = old
            .char_indices()
            .nth(600)
            .map_or(old.len(), |(index, _)| index);
        return ToolOutcome::error(format!(
            "edit_file: search text was not found in {raw}.\nI searched for:\n---\n{}\n---\nCurrent file excerpt ({} bytes total):\n---\n{}\n---",
            &old[..searched_end],
            original.len(),
            &original[..excerpt_end]
        ));
    };
    if updated == original {
        return ToolOutcome::ok(format!("edit_file: {raw} unchanged"));
    }
    if !preview && let Err(error) = fs::write(&path, &updated) {
        return ToolOutcome::error(format!("edit_file write failed: {error}"));
    }
    let diff = simple_diff(&original, &updated, raw);
    let mut outcome = ToolOutcome::ok(format!(
        "edit_file: updated {raw}{}{}",
        if fuzzy {
            " (matched ignoring whitespace)"
        } else {
            ""
        },
        if replace_all {
            " (all occurrences)"
        } else {
            ""
        }
    ));
    outcome.diff = Some(diff);
    outcome.files_changed.push(raw.to_owned());
    outcome
}

/// Match a multiline search block ignoring leading/trailing whitespace and
/// collapsing runs of whitespace on each line.
fn fuzzy_replace(
    original: &str,
    needle: &str,
    replacement: &str,
    replace_all: bool,
) -> Option<String> {
    let needle_lines: Vec<String> = needle
        .lines()
        .map(normalize_space)
        .filter(|line| !line.is_empty())
        .collect();
    if needle_lines.is_empty() {
        return None;
    }
    let original_lines: Vec<&str> = original.split_inclusive('\n').collect();
    let normalized: Vec<String> = original_lines
        .iter()
        .map(|line| normalize_space(line.trim_end_matches(['\r', '\n'])))
        .collect();
    let mut matches = Vec::new();
    if needle_lines.len() == 1 {
        for (index, line) in normalized.iter().enumerate() {
            if line == &needle_lines[0] {
                matches.push((index, index));
            }
        }
    } else {
        for start in 0..=normalized.len().saturating_sub(needle_lines.len()) {
            let mut found = true;
            for (offset, expected) in needle_lines.iter().enumerate() {
                let candidate = &normalized[start + offset];
                if !expected.is_empty() && candidate != expected {
                    found = false;
                    break;
                }
            }
            if found {
                matches.push((start, start + needle_lines.len() - 1));
            }
        }
    }
    if matches.is_empty() {
        return None;
    }
    let mut result = String::new();
    let mut cursor_line = 0usize;
    for (index, (start, end)) in matches.iter().enumerate() {
        if index > 0 && !replace_all {
            break;
        }
        result.extend(original_lines[cursor_line..*start].iter().copied());
        let original_block = &original_lines[*start..=*end];
        let has_trailing_newline = original_block
            .last()
            .is_some_and(|line| line.ends_with('\n'));
        let indent: String = original_lines[*start]
            .chars()
            .take_while(|ch| ch.is_whitespace() && *ch != '\n')
            .collect();
        let mut replaced = replacement.to_owned();
        if !indent.is_empty() && !replacement.starts_with(&indent) {
            replaced = replacement
                .lines()
                .map(|line| format!("{indent}{line}"))
                .collect::<Vec<_>>()
                .join("\n");
        }
        if has_trailing_newline && !replaced.ends_with('\n') {
            replaced.push('\n');
        }
        result.push_str(&replaced);
        cursor_line = end + 1;
    }
    result.extend(original_lines[cursor_line..].iter().copied());
    Some(result)
}

fn normalize_space(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn simple_diff(old: &str, new: &str, path: &str) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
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
    diff.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        prefix + 1,
        old_lines.len().saturating_sub(prefix + suffix),
        prefix + 1,
        new_lines.len().saturating_sub(prefix + suffix)
    ));
    for line in &old_lines[prefix..old_lines.len() - suffix] {
        diff.push_str(&format!("-{line}\n"));
    }
    for line in &new_lines[prefix..new_lines.len() - suffix] {
        diff.push_str(&format!("+{line}\n"));
    }
    diff
}

const SKIP_DIRS: [&str; 7] = [
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    ".idea",
    ".DS_Store",
];

fn glob(runtime: &ToolRuntime, input: &Value, cancellation: &Cancellation) -> ToolOutcome {
    let pattern = input["pattern"].as_str().unwrap_or("");
    if pattern.is_empty() {
        return ToolOutcome::error("glob requires pattern");
    }
    let base = match runtime.read_path(input["path"].as_str().unwrap_or("")) {
        Ok(path) => path,
        Err(e) => return ToolOutcome::error(e),
    };
    let mut matches = Vec::new();
    let mut stack = vec![base.clone()];
    let mut visited = 0usize;
    while let Some(directory) = stack.pop() {
        if cancellation.is_cancelled() {
            return ToolOutcome::error("glob cancelled");
        }
        visited += 1;
        if visited > 20_000 || matches.len() >= 2000 {
            break;
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if SKIP_DIRS.contains(&name.as_str()) || name.starts_with('.') && name != ".github"
                {
                    continue;
                }
                stack.push(path);
            } else if file_type.is_file() {
                let relative = path
                    .strip_prefix(&base)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let matched = if pattern.contains('/') {
                    glob_match(pattern, &relative)
                } else {
                    glob_match(pattern, &name) || glob_match(pattern, &relative)
                };
                if matched {
                    let display = path
                        .strip_prefix(&runtime.root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .to_string();
                    matches.push(display);
                }
            }
        }
    }
    matches.sort();
    if matches.is_empty() {
        ToolOutcome::ok("No files matched.")
    } else {
        let total = matches.len();
        let mut output = matches.into_iter().take(500).collect::<Vec<_>>().join("\n");
        if total > 500 {
            output.push_str(&format!("\n… {total} matches total; showing first 500"));
        }
        ToolOutcome::ok(output)
    }
}

fn glob_match(pattern: &str, value: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let v: Vec<char> = value.chars().collect();
    fn go(p: &[char], v: &[char]) -> bool {
        if p.is_empty() {
            return v.is_empty();
        }
        if p[0] == '*' {
            if p.len() > 1 && p[1] == '*' {
                let mut rest = &p[2..];
                if rest.first() == Some(&'/') {
                    rest = &rest[1..];
                }
                return (0..=v.len()).any(|skip| go(rest, &v[skip..]));
            }
            let rest = &p[1..];
            for skip in 0..=v.len() {
                if go(rest, &v[skip..]) {
                    return true;
                }
                if skip < v.len() && v[skip] == '/' {
                    break;
                }
            }
            return false;
        }
        if p[0] == '?' {
            return !v.is_empty() && v[0] != '/' && go(&p[1..], &v[1..]);
        }
        !v.is_empty() && v[0] == p[0] && go(&p[1..], &v[1..])
    }
    go(&p, &v)
}

fn grep(runtime: &ToolRuntime, input: &Value, cancellation: &Cancellation) -> ToolOutcome {
    let pattern = input["pattern"].as_str().unwrap_or("");
    if pattern.is_empty() {
        return ToolOutcome::error("grep requires pattern");
    }
    let case_sensitive = input["case_sensitive"].as_bool().unwrap_or(true);
    let filter = input["glob"].as_str().filter(|value| !value.is_empty());
    let max_results = input["max_results"].as_u64().unwrap_or(200).clamp(1, 2000) as usize;
    let base = match runtime.read_path(input["path"].as_str().unwrap_or("")) {
        Ok(path) => path,
        Err(e) => return ToolOutcome::error(e),
    };
    if !base.exists() {
        return ToolOutcome::error(format!("Search path does not exist: {}", base.display()));
    }
    let needle = if case_sensitive {
        pattern.to_owned()
    } else {
        pattern.to_lowercase()
    };
    let mut files = Vec::new();
    if base.is_file() {
        files.push(base.clone());
    } else {
        let mut stack = vec![base.clone()];
        while let Some(directory) = stack.pop() {
            if cancellation.is_cancelled() {
                return ToolOutcome::error("grep cancelled");
            }
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_dir() {
                    if !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                        stack.push(path);
                    }
                } else if file_type.is_file() {
                    let relative = path
                        .strip_prefix(&base)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    if filter.is_some_and(|glob| {
                        !glob_match(glob, &name) && !glob_match(glob, &relative)
                    }) {
                        continue;
                    }
                    files.push(path);
                }
            }
        }
        files.sort();
    }
    let mut results = Vec::new();
    for path in files {
        if cancellation.is_cancelled() {
            return ToolOutcome::error("grep cancelled");
        }
        if results.len() > max_results {
            break;
        }
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if metadata.len() > 2 * 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.iter().take(1024).any(|byte| *byte == 0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let display = path
            .strip_prefix(&runtime.root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        for (index, line) in text.lines().enumerate() {
            let haystack = if case_sensitive {
                line.to_owned()
            } else {
                line.to_lowercase()
            };
            if haystack.contains(&needle) {
                results.push(format!("{display}:{}:{line}", index + 1));
                if results.len() > max_results {
                    break;
                }
            }
        }
    }
    if results.is_empty() {
        ToolOutcome::ok("No matches.")
    } else {
        let truncated = results.len() > max_results;
        results.truncate(max_results);
        let mut output = results.join("\n");
        if truncated {
            output.push_str(&format!("\nResults limited to {max_results}; narrow the path or pattern, or increase max_results."));
        }
        ToolOutcome::ok(output)
    }
}

#[derive(Default)]
pub struct BashJobs {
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

async fn bash(runtime: &ToolRuntime, input: &Value, cancellation: &Cancellation) -> ToolOutcome {
    if input.get("job_id").is_some() || input.get("action").is_some() {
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
    if input
        .get("background")
        .is_some_and(|flag| !flag.is_boolean())
    {
        return ToolOutcome::error("background must be boolean");
    }
    if input["background"] != true {
        return run_shell(&runtime.root, &runtime.access, input, cancellation).await;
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
        let shell = run_shell(&root, &access, &input, &child);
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

async fn run_shell(
    workspace: &Path,
    access: &ToolAccess,
    input: &Value,
    cancellation: &Cancellation,
) -> ToolOutcome {
    if cancellation.is_cancelled() {
        return ToolOutcome::error("Command cancelled before launch");
    }
    let command = input["command"].as_str().unwrap_or("");
    if command.trim().is_empty() {
        return ToolOutcome::error("bash requires command");
    }
    let timeout_ms = input["timeout_ms"]
        .as_u64()
        .unwrap_or(30_000)
        .clamp(100, 600_000);
    let mut shell = tokio::process::Command::new("/usr/bin/bwrap");
    if access.sandbox.is_some() {
        // Only the runtime and explicitly selected workspaces enter the mount namespace.
        shell
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", "/tmp")
            .env("LANG", "C.UTF-8");
        for path in [
            "/usr",
            "/bin",
            "/sbin",
            "/lib",
            "/lib64",
            "/etc/ld.so.cache",
        ] {
            shell.args(["--ro-bind-try", path, path]);
        }
        if !access.no_network {
            for path in [
                "/etc/hosts",
                "/etc/resolv.conf",
                "/etc/nsswitch.conf",
                "/etc/ssl/certs",
            ] {
                shell.args(["--ro-bind-try", path, path]);
            }
        }
    } else {
        shell.args(["--ro-bind", "/", "/"]);
    }
    shell.args(["--tmpfs", "/tmp", "--tmpfs", "/run"]);
    for root in std::iter::once(workspace).chain(access.extra_dirs.iter().map(PathBuf::as_path)) {
        if !safe_workspace(root) || root.canonicalize().as_deref().ok() != Some(root) {
            return ToolOutcome::error("bash requires an unchanged non-system workspace");
        }
        shell.arg("--bind").arg(root).arg(root);
    }
    shell.arg("--unshare-all");
    if !access.no_network {
        shell.arg("--share-net");
    }
    let mut child = match shell
        .arg("--chdir")
        .arg(workspace)
        .args([
            "--die-with-parent",
            "--new-session",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--",
            "/bin/bash",
            "--noprofile",
            "--norc",
            "-c",
        ])
        .arg(command)
        .current_dir(workspace)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .process_group(0)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return ToolOutcome::error(format!("bash spawn failed: {error}")),
    };
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_output = Arc::new(Mutex::new(CappedOutput::default()));
    let stderr_output = Arc::new(Mutex::new(CappedOutput::default()));
    let mut read_stdout = tokio::spawn(read_capped(stdout, 64 * 1024, stdout_output.clone()));
    let mut read_stderr = tokio::spawn(read_capped(stderr, 32 * 1024, stderr_output.clone()));
    let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms));
    tokio::pin!(deadline);
    let mut interrupted = false;
    let mut timed_out = false;
    let status = tokio::select! {
        biased;
        _ = wait_cancel(cancellation) => {
            interrupted = true;
            kill_group(pid);
            let _ = child.kill().await;
            child.wait().await.ok()
        }
        _ = &mut deadline => {
            timed_out = true;
            kill_group(pid);
            let _ = child.kill().await;
            child.wait().await.ok()
        }
        status = child.wait() => status.ok(),
    };
    tokio::select! {
        biased;
        _ = wait_cancel(cancellation) => {
            interrupted = true;
            kill_group(pid);
            read_stdout.abort();
            read_stderr.abort();
        }
        _ = &mut deadline => {
            timed_out = true;
            kill_group(pid);
            read_stdout.abort();
            read_stderr.abort();
        }
        _ = async { tokio::join!(&mut read_stdout, &mut read_stderr) } => {}
    }
    let out = stdout_output.lock().unwrap().text(64 * 1024);
    let err = stderr_output.lock().unwrap().text(32 * 1024);

    let mut output = String::new();
    if !out.trim().is_empty() {
        output.push_str(&out);
        if !output.ends_with('\n') {
            output.push('\n');
        }
    }
    if !err.trim().is_empty() {
        output.push_str("[stderr]\n");
        output.push_str(&err);
        if !output.ends_with('\n') {
            output.push('\n');
        }
    }
    if interrupted {
        output.push_str("[command cancelled and process group killed]\n");
        let mut outcome = ToolOutcome::error(output);
        outcome.files_changed.clear();
        return outcome;
    }
    if timed_out {
        output.push_str(&format!(
            "[timed out after {timeout_ms} ms; process group killed]\n"
        ));
        return ToolOutcome::error(output);
    }
    let code = status.and_then(|status| status.code()).unwrap_or(-1);
    output.push_str(&format!("[exit code {code}]\n"));
    let mut outcome = ToolOutcome {
        output,
        is_error: code != 0,
        diff: None,
        files_changed: Vec::new(),
        image: None,
    };
    if code != 0 && outcome.output.is_empty() {
        outcome.output.push_str("command failed with no output");
    }
    outcome
}

async fn wait_cancel(cancellation: &Cancellation) {
    while !cancellation.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn kill_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
    }
}

#[derive(Default)]
struct CappedOutput {
    kept: Vec<u8>,
    truncated: bool,
}

impl CappedOutput {
    fn text(&self, limit: usize) -> String {
        let mut text = String::from_utf8_lossy(&self.kept).into_owned();
        if self.truncated {
            text.push_str(&format!("\n… output truncated at {limit} bytes\n"));
        }
        text
    }
}

async fn read_capped<R: AsyncReadExt + Unpin>(
    reader: Option<R>,
    limit: usize,
    output: Arc<Mutex<CappedOutput>>,
) {
    let Some(mut reader) = reader else {
        return;
    };
    let mut buffer = [0u8; 8192];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(size) => {
                let mut output = output.lock().unwrap();
                if output.kept.len() < limit {
                    let take = size.min(limit - output.kept.len());
                    output.kept.extend_from_slice(&buffer[..take]);
                    if take < size {
                        output.truncated = true;
                    }
                } else {
                    output.truncated = true;
                }
            }
        }
    }
}

fn todo_write(runtime: &ToolRuntime, input: &Value) -> ToolOutcome {
    let Some(items) = input["todos"]
        .as_array()
        .or_else(|| input["items"].as_array())
    else {
        return ToolOutcome::error("todo_write requires todos array");
    };
    let mut todos = Vec::new();
    for item in items {
        let content = item["content"]
            .as_str()
            .or_else(|| item["task"].as_str())
            .unwrap_or("")
            .trim()
            .to_owned();
        if content.is_empty() {
            continue;
        }
        let status = match item["status"].as_str().unwrap_or("pending") {
            "in_progress" | "in-progress" | "doing" => "in_progress",
            "completed" | "done" => "completed",
            _ => "pending",
        };
        todos.push(TodoItem {
            content,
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
            access: Default::default(),
            jobs: Default::default(),
            root: root.to_path_buf(),
            todos: Arc::new(Mutex::new(Vec::new())),
            read_only: false,
        }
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
    fn read_file_ranges_edit_exact_fuzzy_and_miss_report() {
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
        assert!(!fuzzy.is_error, "{}", fuzzy.output);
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
