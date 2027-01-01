//! Owner configuration and static health; only the explicit test route runs MCP.
use accordcode_domain::{AccordError, Result};
use serde::Deserialize;
use serde_json::{Value, json};

use super::runner::Platform;
use crate::mcp::{Server, Servers};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    servers: Vec<Server>,
    revision: Option<String>,
    #[serde(default)]
    confirmed_removals: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Removal {
    confirm: String,
    revision: String,
}

pub(super) fn snapshot(platform: &Platform) -> Result<Value> {
    let store = &platform.config;
    let document = store.load_mcp()?;
    let config = platform.load_config()?;
    let mut health = crate::mcp::health(
        &document,
        &platform.cwd,
        &store.mcp_path(),
        &store.access,
        config.is_directory_trusted(&platform.cwd),
    );
    let revision = document.revision()?;
    health["revision"] = json!(revision);
    Ok(json!({"servers":document.servers,"revision":revision,
        "available":health["available"],"reason":health["reason"],"read_only":store.access.read_only(),"health":health}))
}

pub(super) fn update(platform: &Platform, body: Value) -> Result<Value> {
    let update: Update = serde_json::from_value(body).map_err(|_| {
        AccordError::invalid("Expected MCP servers, revision and confirmed removals")
    })?;
    platform.config.save_mcp_checked(
        &Servers {
            servers: update.servers,
        },
        update.revision.as_deref(),
        &update.confirmed_removals,
    )?;
    snapshot(platform)
}

pub(super) fn remove(platform: &Platform, id: &str, body: Value) -> Result<Value> {
    let removal: Removal = serde_json::from_value(body)
        .map_err(|_| AccordError::invalid("Confirm MCP server ID and configuration revision"))?;
    if !crate::mcp::valid_id(id) || removal.confirm != id {
        return Err(AccordError::invalid("Confirm the configured MCP server ID"));
    }
    let mut document = platform.config.load_mcp()?;
    if !document.servers.iter().any(|s| s.id == id) {
        return Err(AccordError::invalid("Unknown MCP server"));
    }
    document.servers.retain(|s| s.id != id);
    platform
        .config
        .save_mcp_checked(&document, Some(&removal.revision), &[id.to_owned()])?;
    snapshot(platform)
}

pub(super) fn health(platform: &Platform) -> Result<Value> {
    let store = &platform.config;
    let document = store.load_mcp()?;
    let trusted = platform.load_config()?.is_directory_trusted(&platform.cwd);
    let mut health = crate::mcp::health(
        &document,
        &platform.cwd,
        &store.mcp_path(),
        &store.access,
        trusted,
    );
    health["revision"] = json!(document.revision()?);
    Ok(health)
}
