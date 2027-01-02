use std::collections::BTreeMap;

use accordcode_domain::{
    ContentBlock, FinishReason, NormalizedRequest, Result, StreamEvent, Usage,
};
use serde_json::{Value, json};

use crate::{
    sse::Frame,
    transport::{
        ToolCall, counter, failure, finish_reason, index, invalid_stream, parse, text, unsupported,
    },
};

pub(crate) fn body(request: &NormalizedRequest) -> Result<Value> {
    let target = std::env::var("ACCORDCODE_ANTHROPIC_CACHE").ok();
    body_with_cache(request, target.as_deref())
}

pub(crate) fn body_with_cache(request: &NormalizedRequest, target: Option<&str>) -> Result<Value> {
    let messages: Vec<Value> = request.messages.iter().map(|message| {
        let content: Vec<Value> = message.content.iter().map(|block| match block {
            ContentBlock::Text { text } => json!({"type": "text", "text": text}),
            ContentBlock::Image { media_type, data } => json!({"type":"image","source":{"type":"base64","media_type":media_type,"data":data}}),
            ContentBlock::ToolUse { id, name, input } => json!({"type": "tool_use", "id": id, "name": name, "input": input}),
            ContentBlock::ToolResult { tool_use_id, content, is_error } => json!({"type": "tool_result", "tool_use_id": tool_use_id, "content": content, "is_error": is_error}),
        }).collect();
        json!({"role": message.role, "content": content})
    }).collect();
    let mut body = json!({
        "model": request.model.model_id, "max_tokens": request.limits.max_output_tokens,
        "messages": messages, "stream": true,
    });
    if target == Some(request.model.connection_id.as_str()) {
        body["cache_control"] = json!({"type": "ephemeral", "ttl": "5m"});
    }
    if let Some(system) = &request.system {
        body["system"] = json!(system);
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(request.tools.iter().map(|tool| json!({"name": tool.name, "description": tool.description, "input_schema": tool.input_schema})).collect::<Vec<_>>());
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    Ok(body)
}

enum Block {
    Text { ended: bool },
    Thinking { ended: bool },
    Tool(ToolCall),
}

#[derive(Default)]
pub(crate) struct Decoder {
    started: bool,
    reason: Option<FinishReason>,
    blocks: BTreeMap<u32, Block>,
    usage: Usage,
    final_output_reported: bool,
    cache_creation: u64,
    cache_read: u64,
    input: u64,
}

impl Decoder {
    fn usage(&mut self, usage: &Value) -> Result<()> {
        for (field, target) in [
            ("input_tokens", &mut self.input),
            ("output_tokens", &mut self.usage.output_tokens),
            ("cache_creation_input_tokens", &mut self.cache_creation),
            ("cache_read_input_tokens", &mut self.cache_read),
        ] {
            if usage.get(field).is_some_and(|value| !value.is_null()) {
                *target = counter(usage, field)?;
            }
        }
        self.usage.input_tokens = self
            .input
            .checked_add(self.cache_creation)
            .and_then(|value| value.checked_add(self.cache_read))
            .ok_or_else(invalid_stream)?;
        self.usage.cached_input_tokens = self.cache_read;
        self.usage.cache_write_tokens = self.cache_creation;
        Ok(())
    }

    pub fn push(&mut self, frame: &Frame) -> Result<Vec<StreamEvent>> {
        let value = parse(frame)?;
        let kind = text(&value, "type")?;
        if !frame.event.is_empty() && frame.event != kind {
            return Err(invalid_stream());
        }
        let mut events = Vec::new();
        match kind {
            "ping" => {}
            "error" => {
                return Err(failure(
                    "Anthropic stream reported an error; details withheld",
                ));
            }
            "message_start" if !self.started => {
                let message = &value["message"];
                if message["content"]
                    .as_array()
                    .is_none_or(|content| !content.is_empty())
                {
                    return Err(unsupported());
                }
                counter(&message["usage"], "input_tokens")?;
                counter(&message["usage"], "output_tokens")?;
                self.usage(&message["usage"])?;
                self.started = true;
            }
            "content_block_start" if self.started && self.reason.is_none() => {
                let block_index = index(&value, "index")?;
                if self.blocks.contains_key(&block_index) || self.blocks.len() >= 1024 {
                    return Err(invalid_stream());
                }
                let block = &value["content_block"];
                let block = match text(block, "type")? {
                    "text" => {
                        let initial = text(block, "text")?;
                        if !initial.is_empty() {
                            events.push(StreamEvent::TextDelta {
                                block_index,
                                text: initial.to_owned(),
                            });
                        }
                        Block::Text { ended: false }
                    }
                    "thinking" => {
                        let initial = block.get("thinking").and_then(Value::as_str).unwrap_or("");
                        let delta = block
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|_| initial.is_empty())
                            .unwrap_or(initial);
                        if !delta.is_empty() {
                            events.push(StreamEvent::ReasoningDelta {
                                block_index,
                                text: delta.to_owned(),
                            });
                        }
                        Block::Thinking { ended: false }
                    }
                    "tool_use" => {
                        let mut tool = ToolCall {
                            id: text(block, "id")?.to_owned(),
                            name: text(block, "name")?.to_owned(),
                            ..ToolCall::default()
                        };
                        if self.blocks.values().any(|entry| matches!(entry, Block::Tool(previous) if previous.id == tool.id)) { return Err(invalid_stream()); }
                        events.push(tool.start(block_index)?);
                        let input = block["input"].as_object().ok_or_else(invalid_stream)?;
                        if !input.is_empty() {
                            events.push(tool.delta(block_index, &block["input"].to_string())?);
                        }
                        Block::Tool(tool)
                    }
                    _ => return Err(unsupported()),
                };
                self.blocks.insert(block_index, block);
            }
            "content_block_delta" if self.started && self.reason.is_none() => {
                let block_index = index(&value, "index")?;
                let block = self
                    .blocks
                    .get_mut(&block_index)
                    .ok_or_else(invalid_stream)?;
                let delta = &value["delta"];
                match (block, text(delta, "type")?) {
                    (Block::Text { ended: false }, "text_delta") => {
                        events.push(StreamEvent::TextDelta {
                            block_index,
                            text: text(delta, "text")?.to_owned(),
                        })
                    }
                    (Block::Thinking { ended: false }, "thinking_delta") => {
                        events.push(StreamEvent::ReasoningDelta {
                            block_index,
                            text: text(delta, "thinking")?.to_owned(),
                        })
                    }
                    (Block::Thinking { ended: false }, "signature_delta") => {}
                    (Block::Tool(tool), "input_json_delta") => {
                        events.push(tool.delta(block_index, text(delta, "partial_json")?)?)
                    }
                    _ => return Err(unsupported()),
                }
            }
            "content_block_stop" if self.started && self.reason.is_none() => {
                let block_index = index(&value, "index")?;
                match self
                    .blocks
                    .get_mut(&block_index)
                    .ok_or_else(invalid_stream)?
                {
                    Block::Text { ended } if !*ended => *ended = true,
                    Block::Thinking { ended } if !*ended => *ended = true,
                    Block::Tool(tool) => events.extend(tool.end(block_index)?),
                    _ => return Err(invalid_stream()),
                }
            }
            "message_delta" if self.started => {
                if let Some(reason) = value["delta"]["stop_reason"].as_str() {
                    if self.reason.is_some() {
                        return Err(invalid_stream());
                    }
                    self.reason = Some(finish_reason(reason)?);
                }
                if let Some(usage) = value.get("usage") {
                    self.usage(usage)?;
                    // Usage is cumulative. A message_start count or an
                    // intermediate delta does not prove the final output.
                    if self.reason.is_some()
                        && usage
                            .get("output_tokens")
                            .is_some_and(|tokens| !tokens.is_null())
                    {
                        self.final_output_reported = true;
                    }
                }
            }
            "message_stop" if self.started => {
                if self.blocks.values().any(|block| match block {
                    Block::Text { ended } | Block::Thinking { ended } => !ended,
                    Block::Tool(tool) => !tool.ended,
                }) {
                    return Err(invalid_stream());
                }
                let reason = self.reason.take().ok_or_else(invalid_stream)?;
                // Keep a valid response even when a compatible provider omits
                // its final usage report. Consumers can measure local output
                // but must not mistake the initial token count for the total.
                if self.final_output_reported {
                    events.push(StreamEvent::Usage(self.usage.clone()));
                }
                events.push(StreamEvent::Finished(reason));
            }
            _ => return Err(unsupported()),
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(decoder: &mut Decoder, value: Value) -> Vec<StreamEvent> {
        decoder
            .push(&Frame {
                event: value["type"].as_str().unwrap().to_owned(),
                data: value.to_string(),
            })
            .unwrap()
    }

    fn finish(terminal: Value, intermediate: Option<u64>) -> Vec<StreamEvent> {
        let mut decoder = Decoder::default();
        event(
            &mut decoder,
            json!({"type":"message_start","message":{"content":[],"usage":{"input_tokens":11,"output_tokens":0}}}),
        );
        assert_eq!(
            event(
                &mut decoder,
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"Hello"}})
            ),
            vec![StreamEvent::TextDelta {
                block_index: 0,
                text: "Hello".into()
            }]
        );
        event(&mut decoder, json!({"type":"content_block_stop","index":0}));
        if let Some(count) = intermediate {
            event(
                &mut decoder,
                json!({"type":"message_delta","delta":{},"usage":{"output_tokens":count}}),
            );
        }
        let mut result = event(&mut decoder, terminal);
        result.extend(event(&mut decoder, json!({"type":"message_stop"})));
        result
    }

    #[test]
    fn absent_final_output_usage_never_reuses_start_or_intermediate_count() {
        for terminal in [
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":null}}),
        ] {
            for intermediate in [None, Some(2)] {
                assert_eq!(
                    finish(terminal.clone(), intermediate),
                    vec![StreamEvent::Finished(FinishReason::Stop)]
                );
            }
        }
    }

    #[test]
    fn explicit_terminal_output_count_including_zero_is_authoritative() {
        for total in [0, 5] {
            let events = finish(
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":total}}),
                None,
            );
            assert_eq!(
                events,
                vec![
                    StreamEvent::Usage(Usage {
                        input_tokens: 11,
                        output_tokens: total,
                        ..Usage::default()
                    }),
                    StreamEvent::Finished(FinishReason::Stop)
                ]
            );
        }
    }
}
