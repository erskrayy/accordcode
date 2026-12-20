use accordcode_domain::{
    ContentBlock, FinishReason, MessageRole, NormalizedRequest, Result, StreamEvent, Usage,
};
use serde_json::{Value, json};

use crate::{
    sse::Frame,
    transport::{
        Tools, counter, failure, finish_reason, index, invalid_stream, parse, unsupported,
    },
};

pub(crate) fn body(request: &NormalizedRequest) -> Result<Value> {
    let mut messages = Vec::new();
    if let Some(system) = &request.system {
        messages.push(json!({"role": "system", "content": system}));
    }
    for message in &request.messages {
        let mut content = Vec::new();
        let mut calls = Vec::new();
        for block in &message.content {
            match block {
                ContentBlock::Text { text } => content.push(json!({"type": "text", "text": text})),
                ContentBlock::Image { media_type, data } => content.push(json!({"type":"image_url","image_url":{"url":format!("data:{media_type};base64,{data}")}})),
                ContentBlock::ToolUse { id, name, input } => calls.push(json!({"id": id, "type": "function", "function": {"name": name, "arguments": input.to_string()}})),
                ContentBlock::ToolResult { tool_use_id, content: output, is_error } => {
                    if !content.is_empty() { messages.push(json!({"role": message.role, "content": std::mem::take(&mut content)})); }
                    let output = if *is_error {
                        format!("Error: {output}")
                    } else {
                        output.clone()
                    };
                    messages.push(json!({"role": "tool", "tool_call_id": tool_use_id, "content": output}));
                },
            }
        }
        if !content.is_empty() || !calls.is_empty() {
            let mut encoded = json!({"role": message.role, "content": if content.is_empty() { Value::Null } else { json!(content) }});
            if !calls.is_empty() {
                if message.role != MessageRole::Assistant {
                    return Err(unsupported());
                }
                encoded["tool_calls"] = json!(calls);
            }
            messages.push(encoded);
        }
    }
    let mut body = json!({"model": request.model.model_id, "messages": messages, "max_completion_tokens": request.limits.max_output_tokens, "stream": true, "stream_options": {"include_usage": true}, "n": 1});
    if !request.tools.is_empty() {
        body["tools"] = json!(request.tools.iter().map(|tool| json!({"type": "function", "function": {"name": tool.name, "description": tool.description, "parameters": tool.input_schema, "strict": false}})).collect::<Vec<_>>());
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    Ok(body)
}

#[derive(Default)]
pub(crate) struct Decoder {
    tools: Tools,
    fragments: std::collections::BTreeMap<u32, Vec<String>>,
    reason: Option<FinishReason>,
    usage: Option<Usage>,
    output_chars: u64,
}

impl Decoder {
    pub fn push(&mut self, frame: &Frame) -> Result<Vec<StreamEvent>> {
        if frame.data == "[DONE]" {
            let reason = self.reason.take().ok_or_else(invalid_stream)?;
            let usage = self.usage.take().unwrap_or_else(|| Usage {
                input_tokens: 0,
                output_tokens: self.output_chars.div_ceil(4),
                cached_input_tokens: 0,
                cache_write_tokens: 0,
            });
            return Ok(vec![
                StreamEvent::Usage(usage),
                StreamEvent::Finished(reason),
            ]);
        }
        let value = parse(frame)?;
        if value.get("error").is_some() {
            return Err(failure(
                "OpenAI Chat stream reported an error; details withheld",
            ));
        }
        if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
            let prompt_tokens = counter(usage, "prompt_tokens")?;
            let cached_input_tokens = if usage
                .get("prompt_cache_hit_tokens")
                .is_some_and(|value| !value.is_null())
            {
                counter(usage, "prompt_cache_hit_tokens")?
            } else if usage
                .get("cached_tokens")
                .is_some_and(|value| !value.is_null())
            {
                counter(usage, "cached_tokens")?
            } else if let Some(details) = usage
                .get("prompt_tokens_details")
                .filter(|value| value.is_object())
            {
                if details
                    .get("cached_tokens")
                    .is_some_and(|value| !value.is_null())
                {
                    counter(details, "cached_tokens")?
                } else {
                    0
                }
            } else {
                0
            };
            let parsed = Usage {
                input_tokens: prompt_tokens,
                output_tokens: counter(usage, "completion_tokens")?,
                cached_input_tokens: cached_input_tokens.min(prompt_tokens),
                cache_write_tokens: 0,
            };
            if self
                .usage
                .as_ref()
                .is_some_and(|existing| existing != &parsed)
            {
                return Err(invalid_stream());
            }
            self.usage = Some(parsed);
        }
        let choices = value["choices"].as_array().ok_or_else(invalid_stream)?;
        if choices.len() > 1 {
            return Err(unsupported());
        }
        let Some(choice) = choices.first() else {
            return Ok(Vec::new());
        };
        if index(choice, "index")? != 0 || self.reason.is_some() {
            return Err(invalid_stream());
        }
        let delta = &choice["delta"];
        if !delta.is_object() {
            return Err(invalid_stream());
        }
        for key in ["function_call", "refusal", "audio"] {
            if delta.get(key).is_some_and(|value| !value.is_null()) {
                return Err(unsupported());
            }
        }
        let mut events = Vec::new();
        for key in ["reasoning_content", "reasoning"] {
            if let Some(reasoning) = delta.get(key).filter(|value| !value.is_null()) {
                let text = if let Some(text) = reasoning.as_str() {
                    text.to_owned()
                } else if let Some(text) = reasoning.get("text").and_then(Value::as_str) {
                    text.to_owned()
                } else if let Some(text) = reasoning.get("content").and_then(Value::as_str) {
                    text.to_owned()
                } else {
                    return Err(unsupported());
                };
                if !text.is_empty() {
                    self.output_chars = self
                        .output_chars
                        .saturating_add(text.chars().count() as u64);
                    events.push(StreamEvent::ReasoningDelta {
                        block_index: 0,
                        text,
                    });
                }
            }
        }
        if let Some(content) = delta.get("content").filter(|value| !value.is_null()) {
            let text = content.as_str().ok_or_else(unsupported)?.to_owned();
            self.output_chars = self
                .output_chars
                .saturating_add(text.chars().count() as u64);
            if !text.is_empty() {
                events.push(StreamEvent::TextDelta {
                    block_index: 0,
                    text,
                });
            }
        }
        if let Some(calls) = delta.get("tool_calls").filter(|value| !value.is_null()) {
            for call in calls.as_array().ok_or_else(invalid_stream)? {
                let tool_index = index(call, "index")?;
                tool_index.checked_add(1).ok_or_else(invalid_stream)?;
                if call.get("type").is_some_and(|value| value != "function") {
                    return Err(unsupported());
                }
                let tool = self.tools.entry(tool_index).or_default();
                if let Some(id) = call.get("id") {
                    tool.id.push_str(id.as_str().ok_or_else(invalid_stream)?);
                }
                if let Some(function) = call.get("function") {
                    if let Some(name) = function.get("name") {
                        tool.name
                            .push_str(name.as_str().ok_or_else(invalid_stream)?);
                    }
                    if let Some(arguments) = function.get("arguments") {
                        let fragment = arguments.as_str().ok_or_else(invalid_stream)?;
                        self.output_chars = self
                            .output_chars
                            .saturating_add(fragment.chars().count() as u64);
                        tool.delta(tool_index + 1, fragment)?;
                        if !fragment.is_empty() {
                            self.fragments
                                .entry(tool_index)
                                .or_default()
                                .push(fragment.to_owned());
                        }
                    }
                }
                if tool.id.len() + tool.name.len() > 16384 || self.tools.len() > 1024 {
                    return Err(invalid_stream());
                }
            }
        }
        if let Some(reason) = choice.get("finish_reason").filter(|value| !value.is_null()) {
            let reason = finish_reason(reason.as_str().ok_or_else(invalid_stream)?)?;
            let mut identifiers = std::collections::HashSet::new();
            for (&tool_index, tool) in &mut self.tools {
                if !identifiers.insert(tool.id.clone()) {
                    return Err(invalid_stream());
                }
                let block_index = tool_index + 1;
                events.push(tool.start(block_index)?);
                for fragment in self.fragments.remove(&tool_index).unwrap_or_default() {
                    events.push(StreamEvent::ToolInputDelta {
                        block_index,
                        partial_json: fragment,
                    });
                }
                events.extend(tool.end(block_index)?);
            }
            self.reason = Some(reason);
        }
        Ok(events)
    }
}
