//! Owner-local persistent tool rules. Runtime ceilings and active prompts are
//! intentionally not editable through this interface.
use super::runner::Platform;
use accordcode_domain::{AccordError, Result};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    action: String,
    list: String,
    rule: String,
    revision: String,
    confirm: bool,
}

fn revision(config: &crate::config::AppConfig) -> Result<String> {
    let bytes = serde_json::to_vec(&config.permissions)
        .map_err(|_| AccordError::invalid("Cannot serialize permissions"))?;
    Ok(
        aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// Only new rules must pass strict syntax validation. Existing legacy rules
/// remain visible and can be removed by exact value; they are never normalized.
fn validate_new_rule(list: &str, rule: &str) -> Result<()> {
    let invalid = || {
        AccordError::invalid(
            "Invalid rule: use a known tool name or tool:pattern; only deny may use the global wildcard",
        )
    };
    if rule.len() > 1024
        || rule.is_empty()
        || rule.trim() != rule
        || rule.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    if rule == "*" && list == "deny" {
        return Ok(());
    }
    let (tool, pattern) = rule
        .split_once(':')
        .map_or((rule, None), |(t, p)| (t, Some(p)));
    if !crate::tools::TOOL_NAMES.contains(&tool) || pattern.is_some_and(str::is_empty) {
        return Err(invalid());
    }
    // Never manufacture persistent approvals for dangerous or one-time tools.
    if list == "allow"
        && (crate::tools::is_mcp_tool(tool)
            || crate::tools::is_write_tool(tool)
            || matches!(
                tool,
                "bash" | "ssh_remote" | "browser" | "web_fetch" | "web_search"
            ))
    {
        return Err(AccordError::invalid(
            "This tool requires its normal runtime approval policy; persistent allow is not available here",
        ));
    }
    Ok(())
}

pub(super) fn get(platform: &Platform) -> Result<Value> {
    let config = platform.config.load()?;
    let effective = platform.load_config()?;
    let access = &platform.config.access;
    let project_deny: Vec<_> = crate::tools::TOOL_NAMES
        .iter()
        .filter(|tool| effective.project_denies(tool))
        .copied()
        .collect();
    let blocked: Vec<_> = crate::tools::TOOL_NAMES
        .iter()
        .filter_map(|tool| {
            access
                .blocked(tool)
                .map(|reason| json!({"tool":tool,"reason":reason}))
        })
        .collect();
    let active_modes = platform.active_run_modes();
    Ok(json!({
        "revision":revision(&config)?,
        "allow":config.permissions.allow,
        "deny":config.permissions.deny,
        "project_deny":project_deny,
        "available_tools":crate::tools::TOOL_NAMES,
        "blocked_tools":blocked,
        "active_modes":active_modes,
        "read_only":access.read_only(),
        "full_access":access.full_access,
        "desktop_environment":access.desktop_environment,
        "host_environment":access.host_environment,
        "extra_dirs":access.extra_dirs,
        "no_network":access.no_network,
        "scope":"user_global",
    }))
}

pub(super) fn update(platform: &Platform, body: Value) -> Result<Value> {
    let change: Change = serde_json::from_value(body)
        .map_err(|_| AccordError::invalid("Invalid permission rule change"))?;
    if !change.confirm
        || !matches!(change.action.as_str(), "add" | "remove")
        || !matches!(change.list.as_str(), "allow" | "deny")
        || change.rule.len() > 64 * 1024
    {
        return Err(AccordError::invalid(
            "Confirm the exact permission rule change",
        ));
    }
    super::extensions::writable(platform)?;
    // Block rule mutations while any task is running. Holding the run registry
    // through the synchronous save also prevents a new generation interleaving.
    platform.with_idle_runs(|| {
        let _lock = super::extensions::config_lock(&platform.storage)?;
        let mut config = platform.config.load()?;
        if revision(&config)? != change.revision {
            return Err(AccordError::invalid(
                "Permission rules changed. Refresh and review again.",
            ));
        }
        let rules = if change.list == "allow" {
            &mut config.permissions.allow
        } else {
            &mut config.permissions.deny
        };
        if change.action == "add" {
            validate_new_rule(&change.list, &change.rule)?;
            if rules.contains(&change.rule) {
                return Err(AccordError::invalid("This exact rule already exists"));
            }
            if rules.len() >= 512 {
                return Err(AccordError::invalid("Too many stored rules"));
            }
            rules.push(change.rule);
        } else {
            if !rules.contains(&change.rule) {
                return Err(AccordError::invalid("This exact rule no longer exists"));
            }
            rules.retain(|rule| *rule != change.rule);
        }
        platform.config.save(&config)
    })?;
    get(platform)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_risky_new_allow_rules_and_malformed_rules() {
        for rule in [
            "*",
            "bash:rm *",
            "ssh_remote",
            "mcp_call",
            "browser",
            "write_file:x",
            "web_fetch",
            "unknown",
            "read_file:",
            " read_file",
            "read_file:\n",
        ] {
            assert!(validate_new_rule("allow", rule).is_err(), "{rule}");
        }
        for rule in [
            "*",
            "bash:rm *",
            "ssh_remote",
            "write_file:x",
            "read_file:private/*",
        ] {
            assert!(validate_new_rule("deny", rule).is_ok(), "{rule}");
        }
        assert!(validate_new_rule("allow", "read_file:README.md").is_ok());
        assert!(validate_new_rule("deny", "typo").is_err());
    }
}
