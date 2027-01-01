use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder, OpenOptions},
    io::{Read, Write},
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
    #[serde(skip)]
    project: Preferences,
    #[serde(skip)]
    pub mcp: crate::mcp::Servers,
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
            project: Preferences::default(),
            mcp: Default::default(),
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
    pub fn project_denies(&self, name: &str) -> bool {
        self.project.deny_tools.iter().any(|tool| tool == name)
    }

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

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    #[serde(default)]
    deny_tools: Vec<String>,
    reasoning_effort: Option<accordcode_domain::ReasoningEffort>,
    context_window: Option<u64>,
}

pub struct ConfigStore {
    pub tool_limit: Option<Vec<String>>,
    pub access: crate::tools::ToolAccess,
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
            tool_limit: None,
            access: Default::default(),
        })
    }

    pub fn load(&self) -> Result<AppConfig> {
        let mut config = match fs::read_to_string(&self.path) {
            Ok(text) => {
                let mut config: AppConfig = serde_json::from_str(&text)
                    .map_err(|_| storage_error("Invalid AccordCode config.json"))?;
                ensure_roles(&mut config);
                Ok(config)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(AppConfig::default()),
            Err(_) => Err(storage_error("Cannot read AccordCode config.json")),
        }?;
        config.mcp = self.load_mcp().unwrap_or_default();
        Ok(config)
    }

    pub fn mcp_path(&self) -> PathBuf {
        self.path.with_file_name("mcp-servers.json")
    }

    pub fn load_mcp(&self) -> Result<crate::mcp::Servers> {
        crate::mcp::Servers::load(&self.mcp_path())
    }

    pub fn save_mcp_checked(
        &self,
        servers: &crate::mcp::Servers,
        revision: Option<&str>,
        confirmed_removals: &[String],
    ) -> Result<()> {
        if self.access.read_only() {
            return Err(AccordError::invalid(
                "Read-only workspace: MCP configuration changes are disabled",
            ));
        }
        servers.save_checked(&self.mcp_path(), revision, confirmed_removals)
    }

    pub fn load_for(&self, cwd: &Path) -> Result<AppConfig> {
        Self::apply_project(self.load()?, cwd)
    }

    pub fn trust_and_load(&self, cwd: &Path) -> Result<AppConfig> {
        let mut global = self.load()?;
        let changed = global.trust_directory(cwd);
        let scoped = Self::apply_project(global.clone(), cwd)?;
        if changed {
            self.save(&global)?;
        }
        Ok(scoped)
    }

    fn apply_project(mut config: AppConfig, cwd: &Path) -> Result<AppConfig> {
        if !config.is_directory_trusted(cwd) {
            return Ok(config);
        }
        let dir = cwd.join(".accordcode");
        if dir.is_symlink() {
            return Ok(config);
        }
        for name in ["config.json", "config.local.json"] {
            let path = dir.join(name);
            let invalid = || {
                AccordError::invalid(format!(
                    "Invalid .accordcode/{name}: expected deny_tools (known tool names), reasoning_effort or context_window (1000..100000000)"
                ))
            };
            let metadata = match path.symlink_metadata() {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Err(invalid()),
            };
            if !metadata.is_file() || metadata.len() > 65536 {
                return Err(invalid());
            }
            let mut data = Vec::new();
            fs::File::open(path)
                .and_then(|f| f.take(65537).read_to_end(&mut data))
                .map_err(|_| invalid())?;
            if data.len() > 65536 {
                return Err(invalid());
            }
            let prefs: Preferences = serde_json::from_slice(&data).map_err(|_| invalid())?;
            for tool in prefs.deny_tools {
                if !crate::tools::TOOL_NAMES.contains(&tool.as_str()) {
                    return Err(invalid());
                }
                config.project.deny_tools.push(tool);
            }
            if let Some(level) = prefs.reasoning_effort {
                config.project.reasoning_effort = Some(level);
                config.reasoning_effort = level;
            }
            if let Some(size) = prefs.context_window {
                if !(1000..=100_000_000).contains(&size) {
                    return Err(invalid());
                }
                config.project.context_window = Some(size);
                config.context_window = size;
            }
        }
        Ok(config)
    }

    pub fn refresh(&self, current: &mut AppConfig) -> Result<()> {
        let mut fresh = self.load()?;
        if current.project.reasoning_effort.is_some() {
            fresh.reasoning_effort = current.reasoning_effort;
        }
        if current.project.context_window.is_some() {
            fresh.context_window = current.context_window;
        }
        fresh.project = current.project.clone();
        *current = fresh;
        Ok(())
    }

    pub fn save(&self, config: &AppConfig) -> Result<()> {
        let mut config = config.clone();
        if config.project.reasoning_effort.is_some() || config.project.context_window.is_some() {
            let global = self.load()?;
            if config.project.reasoning_effort.is_some() {
                config.reasoning_effort = global.reasoning_effort;
            }
            if config.project.context_window.is_some() {
                config.context_window = global.context_window;
            }
        }
        let bytes = serde_json::to_vec_pretty(&config)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_preferences_require_trust_and_never_leak_to_user_settings() {
        use accordcode_domain::ReasoningEffort;
        let base = std::env::temp_dir().join(format!("accordcode-prefs-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let store = ConfigStore::open(&base).unwrap();
        let dir = base.join(".accordcode");
        fs::create_dir_all(&dir).unwrap();
        let local = dir.join("config.local.json");
        fs::write(
            dir.join("config.json"),
            r#"{"reasoning_effort":"low","context_window":5000,"deny_tools":["bash"]}"#,
        )
        .unwrap();
        fs::write(
            &local,
            r#"{"context_window":8000,"deny_tools":["write_file"]}"#,
        )
        .unwrap();
        let global = store.load_for(&base).unwrap();
        assert_eq!(global.context_window, default_context_window());
        assert!(!global.project_denies("bash"));
        fs::write(&local, r#"{"deny_tools":["typo"]}"#).unwrap();
        assert!(store.trust_and_load(&base).is_err());
        assert!(!store.load().unwrap().is_directory_trusted(&base));
        fs::write(
            &local,
            r#"{"context_window":8000,"deny_tools":["write_file"]}"#,
        )
        .unwrap();
        let mut scoped = store.trust_and_load(&base).unwrap();
        assert_eq!(scoped.context_window, 8000);
        assert_eq!(scoped.reasoning_effort, ReasoningEffort::Low);
        scoped.reasoning_effort = ReasoningEffort::High;
        store.save(&scoped).unwrap();
        store.refresh(&mut scoped).unwrap();
        assert!(scoped.project_denies("bash"));
        assert!(scoped.project_denies("write_file"));
        assert!(!scoped.project_denies("read_file"));
        assert!(!store.load().unwrap().project_denies("bash"));
        assert_eq!(scoped.reasoning_effort, ReasoningEffort::High);
        assert_eq!(
            store.load().unwrap().context_window,
            default_context_window()
        );
        assert_eq!(
            store.load().unwrap().reasoning_effort,
            ReasoningEffort::Auto
        );
        for invalid in [
            r#"{"deny_tools":["baash"]}"#,
            r#"{"hooks":[]}"#,
            r#"{"permissions":{}}"#,
            r#"{"context_window":1}"#,
        ] {
            fs::write(&local, invalid).unwrap();
            assert!(store.load_for(&base).is_err());
        }
        fs::remove_dir_all(base).unwrap();
    }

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
