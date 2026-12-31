use std::{collections::BTreeMap, fmt};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{AccordError, Result};

fn identifier(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(AccordError::invalid(
            "Identifier must contain 1–128 ASCII letters, digits, hyphens or underscores",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ConnectionId(String);

impl TryFrom<String> for ConnectionId {
    type Error = AccordError;

    fn try_from(value: String) -> Result<Self> {
        identifier(&value)?;
        Ok(Self(value))
    }
}

impl ConnectionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct SecretRef(String);

impl TryFrom<String> for SecretRef {
    type Error = AccordError;

    fn try_from(value: String) -> Result<Self> {
        identifier(&value)?;
        Ok(Self(value))
    }
}

impl SecretRef {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub struct SecretValue(Zeroizing<Vec<u8>>);

impl SecretValue {
    pub fn from_bytes(value: Vec<u8>) -> Result<Self> {
        let value = Zeroizing::new(value);
        if value.is_empty() {
            return Err(AccordError::invalid("Secret must not be empty"));
        }
        Ok(Self(value))
    }

    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretValue([REDACTED])")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiProtocol {
    AnthropicMessages,
    OpenAiChatCompletions,
    OpenAiResponses,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientProfile {
    #[default]
    Default,
    ClaudeCode,
    Codex,
    OpenCode,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Auth {
    ApiKey(SecretRef),
}

/// Explicit prices in USD per million tokens. Missing fields stay unknown.
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelMetadata {
    pub context_window: Option<u64>,
    pub max_output: Option<u64>,
    pub reasoning: Option<bool>,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

impl ModelMetadata {
    pub fn validate(&self) -> Result<()> {
        if [self.input, self.output, self.cache_read, self.cache_write]
            .into_iter()
            .flatten()
            .any(|v| !v.is_finite() || v < 0.0)
            || self.context_window == Some(0)
            || self.max_output == Some(0)
        {
            return Err(AccordError::invalid("Invalid model limits or rates"));
        }
        Ok(())
    }

    pub fn apply_overrides(&mut self, overrides: &Self) -> Result<()> {
        overrides.validate()?;
        macro_rules! overlay { ($($field:ident),*) => {$( self.$field=overrides.$field.or(self.$field); )*}; }
        overlay!(
            context_window,
            max_output,
            reasoning,
            tools,
            vision,
            input,
            output,
            cache_read,
            cache_write
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_out: Option<f64>,
    #[serde(default)]
    pub free: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelCache {
    pub models: Vec<ModelInfo>,
    pub fetched_at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub id: ConnectionId,
    pub name: String,
    pub base_url: String,
    pub protocol: ApiProtocol,
    #[serde(default)]
    pub client_profile: ClientProfile,
    pub auth: Auth,
    pub model_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_cache: Option<ModelCache>,
}

// Only fixed, public compatibility strings may travel in a metadata backup.
const USER_AGENTS: [(&str, &str); 3] = [
    ("codex", "codex_cli_rs (AccordCode)"),
    ("claude_code", "claude-cli (AccordCode)"),
    ("open_code", "opencode (AccordCode)"),
];

impl ConnectionProfile {
    pub fn user_agent_preset(&self) -> &'static str {
        let Some((_, value)) = self
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
        else {
            return "default";
        };
        USER_AGENTS
            .iter()
            .find(|(_, ua)| *ua == value)
            .map_or("custom", |(name, _)| name)
    }

    pub fn has_custom_headers(&self) -> bool {
        !self.headers.is_empty()
            && (self.headers.len() != 1 || matches!(self.user_agent_preset(), "default" | "custom"))
    }

    pub fn set_user_agent_preset(&mut self, preset: &str) -> Result<()> {
        if self.user_agent_preset() == "custom" {
            return Err(AccordError::invalid(
                "Remove the custom User-Agent before choosing a preset",
            ));
        }
        let value = USER_AGENTS.iter().find(|(name, _)| *name == preset);
        if preset != "default" && value.is_none() {
            return Err(AccordError::invalid("Unknown User-Agent preset"));
        }
        self.headers
            .retain(|key, _| !key.eq_ignore_ascii_case("user-agent"));
        if let Some((_, ua)) = value {
            self.headers.insert("user-agent".into(), (*ua).into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub connection_id: ConnectionId,
    pub model_id: String,
}

impl ModelRef {
    pub fn validate(&self) -> Result<()> {
        if self.model_id.trim().is_empty() {
            return Err(AccordError::invalid("Model ID must not be blank"));
        }
        Ok(())
    }
}
