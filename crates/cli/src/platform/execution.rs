//! Execution-only broker. An operation is a short-lived, immutable, one-use
//! capability bound to the authenticated caller, workspace and effective policy.
use super::runner::{Platform, Role, random_hex};
use crate::{
    config::AppConfig,
    tools::{self, Sandbox, ToolAccess, ToolRuntime},
};
use accordcode_domain::{AccordError, Cancellation, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const NAMES: &[&str] = &[
    "read_file",
    "read_files",
    "file_outline",
    "file_stat",
    "glob",
    "list",
    "grep",
    "git_inspect",
    "write_file",
    "edit_file",
    "apply_patch",
    "delete_file",
    "move_file",
    "bash",
    "mcp_list",
    "mcp_call",
];
const TTL: Duration = Duration::from_secs(120);
const MAX_INPUT: usize = 256 * 1024;
#[derive(Default)]
pub(super) struct Broker {
    operations: Mutex<HashMap<String, Operation>>,
}
#[derive(Clone)]
struct Operation {
    owner: Role,
    name: String,
    input: Value,
    revision: Vec<u8>,
    expires: Instant,
    cancel: Cancellation,
    running: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    name: String,
    input: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approve {
    approve: bool,
}

fn invalid(message: impl Into<String>) -> AccordError {
    AccordError::invalid(message)
}
pub(super) fn allowed_owner(role: &Role) -> bool {
    matches!(
        role,
        Role::Admin
            | Role::Device {
                file_access: true,
                ..
            }
    )
}

fn access(platform: &Platform) -> ToolAccess {
    // Do not export host environment, extra workspace grants or credentials.
    // The local shell is always a bounded, isolated, networkless execution.
    ToolAccess {
        sandbox: Some(if platform.config.access.read_only() {
            Sandbox::ReadOnly
        } else {
            Sandbox::WorkspaceWrite
        }),
        no_network: true,
        ..Default::default()
    }
}
fn mcp_access(platform: &Platform) -> ToolAccess {
    let mut access = access(platform);
    access.no_network = platform.config.access.no_network;
    access
}
fn policy(platform: &Platform, role: &Role) -> Result<AppConfig> {
    if !allowed_owner(role) {
        return Err(invalid("File access consent is required"));
    }
    if platform.config.access.full_access {
        return Err(invalid(
            "Execution broker is unavailable in full-access mode",
        ));
    }
    if !tools::safe_workspace(&platform.cwd)
        || platform.cwd.canonicalize().ok().as_ref() != Some(&platform.cwd)
    {
        return Err(invalid("Workspace path is no longer safe"));
    }
    if platform.storage.starts_with(&platform.cwd) {
        return Err(invalid(
            "Move the engine storage outside the execution workspace",
        ));
    }
    let config = platform.load_config()?;
    if !config.is_directory_trusted(&platform.cwd) {
        return Err(invalid(
            "Trust the workspace through the local owner before executing tools",
        ));
    }
    // Hooks would silently execute additional commands not represented in the
    // frozen request. Refuse rather than circumvent or run them.
    if !config.hooks.is_empty() {
        return Err(invalid(
            "Execution broker is unavailable while workspace tool hooks are configured",
        ));
    }
    Ok(config)
}
fn broad_block(config: &AppConfig, name: &str) -> bool {
    config.project_denies(name)||config.permissions.deny.iter().any(|r|r=="*"||r==name)
        || (name=="list"&&(config.project_denies("glob")||config.permissions.deny.iter().any(|r|r=="glob")))
        || (name=="apply_patch"&&(config.project_denies("edit_file")||config.permissions.deny.iter().any(|r|r=="edit_file")))
        || (matches!(name,"read_files"|"file_outline"|"file_stat"|"git_inspect")&&(config.project_denies("read_file")||config.permissions.deny.iter().any(|r|r=="read_file")))
        // Directory listing and shell can indirectly reveal paths denied to
        // individual file tools; fail closed if an independent deny exists.
        || (matches!(name,"bash"|"glob"|"list"|"git_inspect")&&(
            tools::TOOL_NAMES.iter().any(|n|config.project_denies(n))
            || !config.permissions.deny.is_empty()))
        || (name=="grep"&&(config.project_denies("read_file")||config.project_denies("read_files")))
}
fn tool_allowed(platform: &Platform, config: &AppConfig, name: &str) -> bool {
    NAMES.contains(&name)
        && !broad_block(config, name)
        && (if tools::is_mcp_tool(name) {
            mcp_access(platform).blocked(name).is_none()
                && config.mcp.servers.iter().any(|s| s.enabled)
                && crate::mcp::availability(
                    &platform.cwd,
                    &platform.config.mcp_path(),
                    &mcp_access(platform),
                )
                .is_none()
        } else {
            access(platform).blocked(name).is_none()
        })
        && (!matches!(name, "bash" | "git_inspect") || Path::new("/usr/bin/bwrap").is_file())
}
fn paths(name: &str, input: &Value) -> Vec<String> {
    match name {
        "read_files" => input["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["path"].as_str().map(str::to_owned))
            .collect(),
        "apply_patch" => input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["path"].as_str().map(str::to_owned))
            .collect(),
        "move_file" => ["from", "to"]
            .iter()
            .filter_map(|key| input[*key].as_str().map(str::to_owned))
            .collect(),
        _ => input["path"]
            .as_str()
            .map(str::to_owned)
            .into_iter()
            .collect(),
    }
}
fn check_input(platform: &Platform, config: &AppConfig, name: &str, input: &Value) -> Result<()> {
    if !tool_allowed(platform, config, name) {
        return Err(invalid(
            "Tool is unavailable or denied by the workspace policy",
        ));
    }
    tools::validate_data_tool(name, input).map_err(invalid)?;
    if tools::is_mcp_tool(name) {
        let call = crate::mcp::parse_call(name, input).map_err(invalid)?;
        if !config
            .mcp
            .servers
            .iter()
            .any(|s| s.enabled && s.id == call.server)
        {
            return Err(invalid("MCP server is disabled or not configured"));
        }
    }
    if config.permissions.deny.iter().any(|r| {
        tools::rule_matches(r, name, input)
            || tools::path_denied(r, name, input, &platform.cwd)
            || (name == "list" && tools::rule_matches(r, "glob", input))
    }) {
        return Err(invalid("Tool or path denied by workspace permissions"));
    }
    for raw in paths(name, input) {
        if name == "read_file"
            && ["png", "jpeg", "jpg", "gif", "webp"].contains(
                &Path::new(&raw)
                    .extension()
                    .and_then(|v| v.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str(),
            )
        {
            return Err(invalid(
                "Image payloads are not supported by the text execution broker",
            ));
        }
        if raw.chars().any(char::is_control)
            || crate::routine::workspace_path(&platform.cwd, &raw).is_none()
        {
            return Err(invalid(
                "Path is outside the workspace, linked or protected",
            ));
        }
    }
    if name == "bash"
        && (input.as_object().is_none_or(|o| {
            o.keys()
                .any(|k| !matches!(k.as_str(), "command" | "timeout_ms"))
        }) || input["interactive"] == true
            || input["background"] == true
            || input.get("job_id").is_some()
            || input.get("action").is_some()
            || input.get("text").is_some()
            || input["timeout_ms"].as_u64().unwrap_or(120_000) > 120_000
            || input["command"]
                .as_str()
                .is_none_or(|v| v.is_empty() || v.chars().any(|c| c == '\0')))
    {
        return Err(invalid(
            "Only one-shot commands of at most 120 seconds are supported",
        ));
    }
    Ok(())
}
fn revision(platform: &Platform, config: &AppConfig, name: &str, input: &Value) -> Result<Vec<u8>> {
    let meta = std::fs::metadata(&platform.cwd).map_err(|_| invalid("Workspace disappeared"))?;
    let project_deny: Vec<_> = tools::TOOL_NAMES
        .iter()
        .filter(|n| config.project_denies(n))
        .collect();
    let targets: Vec<_> = if tools::is_write_tool(name) {
        paths(name, input)
            .iter()
            .map(|raw| {
                let path = platform.cwd.join(raw);
                let state = std::fs::symlink_metadata(&path).ok().map(|m| {
                    json!([
                        m.dev(),
                        m.ino(),
                        m.len(),
                        m.mtime(),
                        m.mtime_nsec(),
                        m.ctime(),
                        m.ctime_nsec()
                    ])
                });
                json!([raw, state])
            })
            .collect()
    } else {
        vec![]
    };
    let data=serde_json::to_vec(&json!({"targets":targets,"config":config,"mcp":config.mcp,"project_deny":project_deny,"access":platform.config.access,"root":platform.cwd,"dev":meta.dev(),"ino":meta.ino()})).map_err(|_|invalid("Cannot fingerprint workspace policy"))?;
    Ok(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &data)
        .as_ref()
        .to_vec())
}
fn runtime(platform: &Platform) -> ToolRuntime {
    ToolRuntime {
        output: None,
        access: access(platform),
        root: platform.cwd.clone(),
        read_only: platform.config.access.read_only(),
        jobs: Arc::new(Mutex::new(tools::BashJobs::default())),
        todos: Arc::new(Mutex::new(vec![])),
    }
}
impl Broker {
    pub(super) fn capabilities(&self, platform: &Platform, role: &Role) -> Value {
        match policy(platform, role) {
            Ok(config) => {
                let tools:Vec<_>=tools::definitions().into_iter().filter(|d|tool_allowed(platform,&config,&d.name)).map(|d|{
                    let mut schema=d.input_schema;
                    if tools::is_mcp_tool(&d.name){
                        schema["properties"]["server"]["enum"]=json!(config.mcp.servers.iter().filter(|s|s.enabled).map(|s|&s.id).collect::<Vec<_>>());
                    }
                    let description=if d.name=="bash"{
                        schema=json!({"type":"object","additionalProperties":false,"required":["command"],"properties":{"command":{"type":"string","maxLength":65536},"timeout_ms":{"type":"integer","minimum":100,"maximum":120000}}});
                        "One-shot shell command, isolated to workspace without network or host credentials. Exact command requires owner confirmation. No background or interactive jobs.".to_owned()
                    }else if d.name=="read_file"{"Read a UTF-8 project text file with numbered lines, or a PDF text range. Protected paths, links, and image payloads are unavailable.".to_owned()}else{d.description};
                    json!({"name":d.name,"description":description,"input_schema":schema})
                }).collect();
                json!({"workspace":platform.cwd,"tools":tools,"available":true,"reason":null})
            }
            Err(error) => {
                json!({"workspace":platform.cwd,"tools":[],"available":false,"reason":error.message})
            }
        }
    }
    pub(super) fn prepare(&self, platform: &Platform, role: &Role, body: Value) -> Result<Value> {
        let request: Prepare =
            serde_json::from_value(body).map_err(|_| invalid("Expected tool name and input"))?;
        if serde_json::to_vec(&request.input)
            .map_err(|_| invalid("Invalid input"))?
            .len()
            > MAX_INPUT
        {
            return Err(invalid("Tool input is too large"));
        }
        let config = policy(platform, role)?;
        check_input(platform, &config, &request.name, &request.input)?;
        let revision = revision(platform, &config, &request.name, &request.input)?;
        let requires_confirmation = tools::is_write_tool(&request.name)
            || request.name == "bash"
            || tools::is_mcp_tool(&request.name);
        let action =
            serde_json::to_string_pretty(&request.input).map_err(|_| invalid("Invalid input"))?;
        let mut description = format!(
            "Workspace: {}\nTool: {}\nExact arguments:\n{}",
            platform.cwd.display(),
            request.name,
            action
        );
        if tools::is_mcp_tool(&request.name)
            && let Some(server) = config
                .mcp
                .servers
                .iter()
                .find(|s| s.id == request.input["server"].as_str().unwrap_or(""))
        {
            description.push_str(&format!("\nMCP configured destination: {} · {}\nExecutable arguments: {:?}\nServer output is untrusted.",server.id,server.target(),server.args));
        }
        let id = format!("exec-{}{}", random_hex(), random_hex());
        let mut operations = self
            .operations
            .lock()
            .map_err(|_| invalid("Execution registry unavailable"))?;
        operations.retain(|_, op| op.running || op.expires > Instant::now());
        if operations.len() >= 64 || operations.values().filter(|op| op.owner == *role).count() >= 8
        {
            return Err(invalid(
                "Too many pending operations; cancel or expire old requests",
            ));
        }
        operations.insert(
            id.clone(),
            Operation {
                owner: role.clone(),
                name: request.name,
                input: request.input,
                revision,
                expires: Instant::now() + TTL,
                cancel: Cancellation::default(),
                running: false,
            },
        );
        Ok(
            json!({"operation_id":id,"description":description,"requires_confirmation":requires_confirmation}),
        )
    }
    pub(super) async fn run(
        &self,
        platform: &Platform,
        role: &Role,
        id: &str,
        body: Value,
    ) -> Result<Value> {
        let request: Approve =
            serde_json::from_value(body).map_err(|_| invalid("Expected exact approval"))?;
        if !request.approve {
            return Err(invalid("Explicit approval required"));
        }
        let op = {
            let mut operations = self
                .operations
                .lock()
                .map_err(|_| invalid("Execution registry unavailable"))?;
            operations.retain(|_, op| op.running || op.expires > Instant::now());
            if operations.values().filter(|o| o.running).count() >= 4 {
                return Err(invalid("Execution is busy"));
            }
            let op = operations
                .get_mut(id)
                .filter(|op| op.owner == *role && !op.running)
                .ok_or_else(|| invalid("Unknown, expired or already used operation"))?;
            op.running = true;
            op.clone()
        };
        struct Guard<'a> {
            broker: &'a Broker,
            id: &'a str,
            cancel: Cancellation,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.cancel.cancel();
                if let Ok(mut ops) = self.broker.operations.lock() {
                    ops.remove(self.id);
                }
            }
        }
        let _guard = Guard {
            broker: self,
            id,
            cancel: op.cancel.clone(),
        };
        let config = policy(platform, role)?;
        if revision(platform, &config, &op.name, &op.input)? != op.revision {
            return Err(invalid(
                "Workspace policy changed; prepare and approve again",
            ));
        }
        check_input(platform, &config, &op.name, &op.input)?;
        let mut input = op.input.clone();
        if op.name == "bash" {
            // Frozen command is unchanged; only enforce the broker's safe
            // execution defaults even if omitted by the caller.
            input["timeout_ms"] = json!(input["timeout_ms"].as_u64().unwrap_or(120_000));
            input["tty"] = json!(false);
        }
        let outcome = if tools::is_mcp_tool(&op.name) {
            let call = crate::mcp::parse_call(&op.name, &input).map_err(invalid)?;
            let server = config
                .mcp
                .servers
                .iter()
                .find(|s| s.enabled && s.id == call.server)
                .ok_or_else(|| invalid("MCP server no longer configured"))?;
            match crate::mcp::run(
                server,
                &platform.cwd,
                &mcp_access(platform),
                Some(&platform.config.mcp_path()),
                &call,
                &op.cancel,
            )
            .await
            {
                Ok(v) if v["isError"] == true => tools::ToolOutcome::error(v.to_string()),
                Ok(v) => tools::ToolOutcome::ok(v.to_string()),
                Err(e) => tools::ToolOutcome::error(e),
            }
        } else {
            tools::execute(&runtime(platform), &op.name, &input, &op.cancel, &config).await
        };
        Ok(
            json!({"output":outcome.output,"is_error":outcome.is_error,"diff":outcome.diff,"files_changed":outcome.files_changed}),
        )
    }
    pub(super) fn cancel(&self, role: &Role, id: &str) -> Result<Value> {
        let mut operations = self
            .operations
            .lock()
            .map_err(|_| invalid("Execution registry unavailable"))?;
        let op = operations
            .get(id)
            .filter(|op| op.owner == *role)
            .ok_or_else(|| invalid("Unknown operation"))?;
        op.cancel.cancel();
        if !op.running {
            operations.remove(id);
        }
        Ok(json!({"cancelled":true}))
    }
    pub(super) fn revoke(&self, device: &str) {
        if let Ok(mut operations) = self.operations.lock() {
            operations.retain(|_, op| {
                if matches!(&op.owner,Role::Device{id,..} if id==device) {
                    op.cancel.cancel();
                    op.running
                } else {
                    true
                }
            });
        }
    }
}
