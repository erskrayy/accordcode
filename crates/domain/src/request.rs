use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{AccordError, ModelRef, Result};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        media_type: String,
        data: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: MessageRole,
    pub content: Vec<ContentBlock>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestLimits {
    pub max_output_tokens: u32,
    pub timeout_ms: u64,
}

/// Auto omits provider controls and preserves the provider's default behavior.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    #[default]
    Auto,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRequest {
    pub model: ModelRef,
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDefinition>,
    pub limits: RequestLimits,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub reasoning_effort: ReasoningEffort,
}

impl NormalizedRequest {
    pub fn validate(&self) -> Result<()> {
        self.model.validate()?;
        if self.messages.is_empty()
            || self
                .messages
                .iter()
                .any(|message| message.content.is_empty())
        {
            return Err(AccordError::invalid(
                "Request must contain nonempty messages",
            ));
        }
        if self.limits.max_output_tokens == 0 || self.limits.timeout_ms == 0 {
            return Err(AccordError::invalid("Request limits must be positive"));
        }
        Ok(())
    }
}
