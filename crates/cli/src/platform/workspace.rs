//! Native desktop workspace metadata and read-only Git inspection.
use super::runner::Platform;
use accordcode_domain::{AccordError, Result};
use serde_json::{Value, json};
use std::path::Path;

#[path = "git_view.rs"]
mod git_view;

fn inspect_allowed(platform: &Platform, path: Option<&str>) -> Result<()> {
    let rules = platform.load_config()?.permissions.deny;
    let input = path.map_or_else(
        || json!({"action":"status"}),
        |path| json!({"action":"diff","path":path}),
    );
    if rules.iter().any(|rule| {
        rule == "git_inspect"
            || rule.starts_with("git_inspect:")
            || crate::tools::path_denied(rule, "git_inspect", &input, &platform.cwd)
    }) {
        return Err(AccordError::invalid(
            "Git inspection is restricted by workspace permissions",
        ));
    }
    Ok(())
}

pub async fn git_status(platform: &Platform) -> Result<Value> {
    inspect_allowed(platform, None)?;
    let status = git_view::status(&platform.cwd, true)
        .await
        .map_err(AccordError::invalid)?;
    Ok(status.unwrap_or_else(|| json!({"repository":false,"read_only":true})))
}
pub async fn git_compare(platform: &Platform) -> Result<Value> {
    inspect_allowed(platform, None)?;
    git_view::compare(&platform.cwd)
        .await
        .map_err(AccordError::invalid)
}
pub async fn git_diff(platform: &Platform, body: Value) -> Result<Value> {
    let query: git_view::DiffQuery = serde_json::from_value(body)
        .map_err(|_| AccordError::invalid("Invalid Git diff request"))?;
    inspect_allowed(platform, Some(query.path()))?;
    // A rename's old path also needs protection; the unscoped deny guard is
    // conservative for any configured read_file restrictions.
    inspect_allowed(platform, None)?;
    git_view::diff(&platform.cwd, query)
        .await
        .map_err(AccordError::invalid)
}

async fn details(cwd: &Path) -> Option<Value> {
    match git_view::status(cwd, false).await {
        Ok(value) => value,
        Err(message) => Some(
            json!({"branch":"Git","dirty":null,"additions":null,"deletions":null,
            "read_only":true,"unavailable":true,"error":message}),
        ),
    }
}
pub async fn get(platform: &Platform) -> Result<Value> {
    let trusted = platform.load_config()?.is_directory_trusted(&platform.cwd);
    let sandbox = match platform.config.access.sandbox {
        Some(crate::tools::Sandbox::ReadOnly) => "read-only",
        Some(crate::tools::Sandbox::WorkspaceWrite) => "workspace-write",
        None => "none",
    };
    let git = match inspect_allowed(platform, None) {
        Ok(()) => details(&platform.cwd).await,
        Err(_) => Some(
            json!({"branch":"Git","dirty":null,"read_only":true,"unavailable":true,
            "error":"Git inspection is restricted by workspace permissions"}),
        ),
    };
    Ok(json!({
        "workspace": platform.cwd,
        "trusted": trusted,
        "sandbox": sandbox,
        "no_network": platform.config.access.no_network,
        "full_access": platform.config.access.full_access,
        "local_desktop_auto": platform.config.access.desktop_environment
            && !platform.config.access.no_network && !platform.config.access.read_only(),
        "git":git
    }))
}
