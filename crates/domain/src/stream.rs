use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::{AccordError, ErrorKind, Result};

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            return Err(AccordError {
                kind: ErrorKind::Cancelled,
                message: "Operation cancelled".into(),
            });
        }
        Ok(())
    }
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cached_input_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_write_tokens: u64,
    /// Provider-reported subset of output tokens, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolUse,
    Other(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum StreamEvent {
    TextDelta {
        block_index: u32,
        text: String,
    },
    ReasoningDelta {
        block_index: u32,
        text: String,
    },
    /// Local owner preview of the provider's documented visible reasoning.
    /// Never part of the serialized protocol or persisted normalized history.
    #[serde(skip)]
    VendorReasoningDelta {
        text: String,
    },
    ToolStart {
        block_index: u32,
        id: String,
        name: String,
    },
    ToolInputDelta {
        block_index: u32,
        partial_json: String,
    },
    ToolEnd {
        block_index: u32,
    },
    Usage(Usage),
    Finished(FinishReason),
    Error(AccordError),
    Cancelled,
}
