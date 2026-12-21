use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use accordcode_domain::{AccordError, ErrorKind, ModelRef, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Permissions {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HookConfig {
    pub event: String,
    pub matcher: String,
    pub command: String,
    #[serde(default = "default_hook_timeout")]
    pub timeout_ms: u64,
}

fn default_hook_timeout() -> u64 {
    30_000
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleConfig {
    pub name: String,
    #[serde(default)]
    pub model: Option<ModelRef>,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    #[serde(default)]
    pub enabled: bool,
}

fn default_temperature() -> f32 {
    0.2
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Price {
    pub input_per_million: f64,
    pub output_per_million: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_per_million: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_per_million: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub reasoning_effort: accordcode_domain::ReasoningEffort,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub hooks: Vec<HookConfig>,
    #[serde(default)]
    pub roles: Vec<RoleConfig>,
    #[serde(default)]
    pub prices: BTreeMap<String, Price>,
    #[serde(default = "default_context_window")]
    pub context_window: u64,
    #[serde(default)]
    pub arena_display: String,
    #[serde(default)]
    pub trusted_directories: Vec<String>,
}

fn default_context_window() -> u64 {
    128_000
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            reasoning_effort: Default::default(),
            permissions: Permissions::default(),
            hooks: Vec::new(),
            roles: default_roles(),
            prices: BTreeMap::new(),
            context_window: default_context_window(),
            arena_display: "arena".to_owned(),
            trusted_directories: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn is_directory_trusted(&self, cwd: &Path) -> bool {
        let canonical = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        self.trusted_directories.iter().any(|entry| {
            let trusted = Path::new(entry);
            let trusted = fs::canonicalize(trusted).unwrap_or_else(|_| trusted.to_path_buf());
            canonical == trusted || canonical.starts_with(&trusted)
        })
    }

    pub fn trust_directory(&mut self, cwd: &Path) -> bool {
        if self.is_directory_trusted(cwd) {
            return false;
        }
        let canonical = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        self.trusted_directories
            .push(canonical.to_string_lossy().into_owned());
        true
    }
}

pub fn default_roles() -> Vec<RoleConfig> {
    [
        ("planner", 0.2),
        ("critic", 0.1),
        ("implementer", 0.2),
        ("reviewer", 0.1),
        ("fixer", 0.2),
    ]
    .into_iter()
    .map(|(name, temperature)| RoleConfig {
        name: name.to_owned(),
        model: None,
        temperature,
        enabled: true,
    })
    .collect()
}

pub struct ConfigStore {
    path: PathBuf,
}

fn storage_error(message: &'static str) -> AccordError {
    AccordError {
        kind: ErrorKind::Storage,
        message: message.to_owned(),
    }
}

impl ConfigStore {
    pub fn open(storage: &Path) -> Result<Self> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(storage)
            .map_err(|_| storage_error("Cannot create settings directory"))?;
        Ok(Self {
            path: storage.join("config.json"),
        })
    }

    pub fn load(&self) -> Result<AppConfig> {
        match fs::read_to_string(&self.path) {
            Ok(text) => {
                let mut config: AppConfig = serde_json::from_str(&text)
                    .map_err(|_| storage_error("Invalid AccordCode config.json"))?;
                ensure_roles(&mut config);
                Ok(config)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(AppConfig::default()),
            Err(_) => Err(storage_error("Cannot read AccordCode config.json")),
        }
    }

    pub fn save(&self, config: &AppConfig) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(config)
            .map_err(|_| storage_error("Cannot serialize AccordCode config"))?;
        let temporary = self.path.with_extension("json.tmp");
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|_| storage_error("Cannot write AccordCode config"))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temporary, &self.path))
            .map_err(|_| storage_error("Cannot commit AccordCode config"))?;
        Ok(())
    }
}

fn ensure_roles(config: &mut AppConfig) {
    for default in default_roles() {
        if !config.roles.iter().any(|role| role.name == default.name) {
            config.roles.push(default);
        }
    }
}

pub fn parse_headers_field(text: &str) -> Result<BTreeMap<String, String>> {
    let mut headers = BTreeMap::new();
    for part in text.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (name, value) = part
            .split_once(':')
            .ok_or_else(|| AccordError::invalid("Headers must use Name: Value; Name2: Value2"))?;
        let name = name.trim();
        let value = value.trim();
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            || value.chars().any(char::is_control)
        {
            return Err(AccordError::invalid("Invalid custom HTTP header"));
        }
        headers.insert(name.to_owned(), value.to_owned());
    }
    Ok(headers)
}

pub fn format_headers(headers: &BTreeMap<String, String>) -> String {
    headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn estimate_tokens(messages: &[accordcode_domain::Message], system: Option<&str>) -> u64 {
    let mut chars = system.map_or(0, str::len);
    for message in messages {
        for block in &message.content {
            chars += match block {
                accordcode_domain::ContentBlock::Text { text } => text.len(),
                accordcode_domain::ContentBlock::Image { data, .. } => data.len(),
                accordcode_domain::ContentBlock::ToolUse { name, input, .. } => {
                    name.len() + input.to_string().len()
                }
                accordcode_domain::ContentBlock::ToolResult { content, .. } => content.len(),
            };
        }
        chars += 8;
    }
    ((chars as u64) / 4).max(1)
}

/// Approximate a request when the provider did not return token usage.
pub fn estimate_context(messages: &[accordcode_domain::Message], cwd: &str) -> u64 {
    let system = crate::agent::base_system_prompt(cwd, None);
    let tools = serde_json::to_string(&crate::tools::definitions()).unwrap_or_default();
    estimate_tokens(messages, Some(&system)).saturating_add((tools.len() as u64).div_ceil(4))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_trust_matches_children_and_persists() {
        let base = std::env::temp_dir().join(format!(
            "accordcode-config-trust-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let child = base.join("sub");
        fs::create_dir_all(&child).unwrap();
        let mut config = AppConfig::default();
        assert!(!config.is_directory_trusted(&base));
        assert!(config.trust_directory(&base));
        assert!(!config.trust_directory(&base));
        assert!(config.is_directory_trusted(&base));
        assert!(config.is_directory_trusted(&child));
        let store = ConfigStore::open(&base).unwrap();
        store.save(&config).unwrap();
        let loaded = store.load().unwrap();
        assert!(loaded.is_directory_trusted(&child));
        let _ = fs::remove_dir_all(&base);
    }
}
