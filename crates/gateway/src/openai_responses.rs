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
    let mut input = Vec::new();
    for message in &request.messages {
        for block in &message.content {
            input.push(match block {
                ContentBlock::Text { text } => json!({"role": message.role, "content": text}),
                ContentBlock::Image { media_type, data } => json!({"role":message.role,"content":[{"type":"input_image","image_url":format!("data:{media_type};base64,{data}")}]}),
                ContentBlock::ToolUse { id, name, input } => json!({"type": "function_call", "call_id": id, "name": name, "arguments": input.to_string()}),
                ContentBlock::ToolResult { tool_use_id, content, is_error } => {
                    let output = if *is_error {
                        format!("Error: {content}")
                    } else {
                        content.clone()
                    };
                    json!({"type": "function_call_output", "call_id": tool_use_id, "output": output})
                },
            });
        }
    }
    let effort = if crate::profiles::supported_reasoning_model(&request.model.model_id) {
        request.reasoning_effort
    } else {
        accordcode_domain::ReasoningEffort::Auto
    };
    let mut body = json!({"model": request.model.model_id, "input": input, "max_output_tokens": request.limits.max_output_tokens, "stream": true, "store": false});
    if let Some(system) = &request.system {
        body["instructions"] = json!(system);
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(request.tools.iter().map(|tool| json!({"type": "function", "name": tool.name, "description": tool.description, "parameters": tool.input_schema, "strict": false})).collect::<Vec<_>>());
    }
    if effort != accordcode_domain::ReasoningEffort::Auto {
        body["reasoning"] = json!({"effort": effort});
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    Ok(body)
}

struct Part {
    block_index: u32,
    text: String,
    ended: bool,
}

#[derive(Default)]
struct Summary {
    text: String,
    wrapped: bool,
    text_done: bool,
    closed: bool,
}

enum ItemContent {
    Message(BTreeMap<u32, Part>),
    Reasoning {
        block_index: u32,
        parts: Vec<Summary>,
    },
    Tool {
        block_index: u32,
        tool: ToolCall,
    },
}

struct Item {
    id: String,
    content: ItemContent,
    ended: bool,
}

impl Item {
    fn validate(&self, value: &Value) -> Result<()> {
        if text(value, "id")? != self.id {
            return Err(invalid_stream());
        }
        match &self.content {
            ItemContent::Tool { tool, .. } => {
                if text(value, "type")? != "function_call" {
                    return Err(unsupported());
                }
                if !tool.ended
                    || text(value, "arguments")? != tool.arguments
                    || text(value, "call_id")? != tool.id
                    || text(value, "name")? != tool.name
                {
                    return Err(invalid_stream());
                }
            }
            ItemContent::Reasoning { parts, .. } => {
                if text(value, "type")? != "reasoning" {
                    return Err(invalid_stream());
                }
                let summary = value["summary"].as_array().ok_or_else(invalid_stream)?;
                if summary.len() != parts.len() {
                    return Err(invalid_stream());
                }
                for (entry, part) in summary.iter().zip(parts) {
                    if !part.closed
                        || text(entry, "type")? != "summary_text"
                        || text(entry, "text")? != part.text
                    {
                        return Err(invalid_stream());
                    }
                }
            }
            ItemContent::Message(parts) => {
                if text(value, "type")? != "message" || text(value, "role")? != "assistant" {
                    return Err(unsupported());
                }
                if parts.values().any(|part| !part.ended) {
                    return Err(invalid_stream());
                }
                let final_parts = value["content"].as_array().ok_or_else(invalid_stream)?;
                if final_parts.len() != parts.len() {
                    return Err(invalid_stream());
                }
                for (content_index, final_part) in final_parts.iter().enumerate() {
                    let part = parts
                        .get(&(content_index as u32))
                        .ok_or_else(invalid_stream)?;
                    if text(final_part, "type")? != "output_text"
                        || text(final_part, "text")? != part.text
                        || final_part["annotations"]
                            .as_array()
                            .is_some_and(|values| !values.is_empty())
                    {
                        return Err(unsupported());
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Decoder {
    items: BTreeMap<u32, Item>,
    next_block: u32,
    sequence: Option<u64>,
}

impl Decoder {
    fn block(&mut self) -> Result<u32> {
        let block = self.next_block;
        self.next_block = block.checked_add(1).ok_or_else(invalid_stream)?;
        Ok(block)
    }

    fn item(&mut self, value: &Value) -> Result<&mut Item> {
        let item = self
            .items
            .get_mut(&index(value, "output_index")?)
            .ok_or_else(invalid_stream)?;
        if item.ended || item.id != text(value, "item_id")? {
            return Err(invalid_stream());
        }
        Ok(item)
    }

    pub fn push(&mut self, frame: &Frame) -> Result<Vec<StreamEvent>> {
        let value = parse(frame)?;
        let kind = text(&value, "type")?;
        if !frame.event.is_empty() && frame.event != kind {
            return Err(invalid_stream());
        }
        if let Some(sequence) = value.get("sequence_number") {
            let sequence = sequence.as_u64().ok_or_else(invalid_stream)?;
            if self.sequence.is_some_and(|previous| sequence <= previous) {
                return Err(invalid_stream());
            }
            self.sequence = Some(sequence);
        }
        let mut events = Vec::new();
        match kind {
            "response.created" | "response.in_progress" | "response.queued" => {}
            "error" | "response.failed" => {
                return Err(failure(
                    "OpenAI Responses stream reported an error; details withheld",
                ));
            }
            "response.output_item.added" => {
                let output_index = index(&value, "output_index")?;
                let item = &value["item"];
                let id = text(item, "id")?.to_owned();
                if self.items.contains_key(&output_index)
                    || self.items.values().any(|item| item.id == id)
                    || self.items.len() >= 1024
                {
                    return Err(invalid_stream());
                }
                let content = match text(item, "type")? {
                    "message" => {
                        if text(item, "role")? != "assistant"
                            || item["content"]
                                .as_array()
                                .is_none_or(|parts| !parts.is_empty())
                        {
                            return Err(unsupported());
                        }
                        ItemContent::Message(BTreeMap::new())
                    }
                    "function_call" => {
                        let block_index = self.block()?;
                        let mut tool = ToolCall {
                            id: text(item, "call_id")?.to_owned(),
                            name: text(item, "name")?.to_owned(),
                            ..ToolCall::default()
                        };
                        if self.items.values().any(|item| matches!(&item.content, ItemContent::Tool { tool: previous, .. } if previous.id == tool.id)) { return Err(invalid_stream()); }
                        events.push(tool.start(block_index)?);
                        let arguments = text(item, "arguments")?;
                        if !arguments.is_empty() {
                            events.push(tool.delta(block_index, arguments)?);
                        }
                        ItemContent::Tool { block_index, tool }
                    }
                    "reasoning" => {
                        if item["summary"]
                            .as_array()
                            .is_none_or(|parts| !parts.is_empty())
                        {
                            return Err(unsupported());
                        }
                        ItemContent::Reasoning {
                            block_index: self.block()?,
                            parts: Vec::new(),
                        }
                    }
                    _ => return Err(unsupported()),
                };
                self.items.insert(
                    output_index,
                    Item {
                        id,
                        content,
                        ended: false,
                    },
                );
            }
            "response.content_part.added" => {
                let content_index = index(&value, "content_index")?;
                let part = &value["part"];
                if text(part, "type")? != "output_text"
                    || !text(part, "text")?.is_empty()
                    || part
                        .get("annotations")
                        .and_then(Value::as_array)
                        .is_some_and(|values| !values.is_empty())
                {
                    return Err(unsupported());
                }
                let block_index = self.block()?;
                let ItemContent::Message(parts) = &mut self.item(&value)?.content else {
                    return Err(invalid_stream());
                };
                if parts
                    .insert(
                        content_index,
                        Part {
                            block_index,
                            text: String::new(),
                            ended: false,
                        },
                    )
                    .is_some()
                {
                    return Err(invalid_stream());
                }
            }
            "response.output_text.delta" | "response.output_text.done" => {
                let content_index = index(&value, "content_index")?;
                let ItemContent::Message(parts) = &mut self.item(&value)?.content else {
                    return Err(invalid_stream());
                };
                let part = parts.get_mut(&content_index).ok_or_else(invalid_stream)?;
                if part.ended {
                    return Err(invalid_stream());
                }
                if kind.ends_with(".delta") {
                    let delta = text(&value, "delta")?;
                    if part.text.len() + delta.len() > 8 * 1024 * 1024 {
                        return Err(invalid_stream());
                    }
                    part.text.push_str(delta);
                    events.push(StreamEvent::TextDelta {
                        block_index: part.block_index,
                        text: delta.to_owned(),
                    });
                } else {
                    if text(&value, "text")? != part.text {
                        return Err(invalid_stream());
                    }
                    part.ended = true;
                }
            }
            "response.function_call_arguments.delta" | "response.function_call_arguments.done" => {
                let ItemContent::Tool { block_index, tool } = &mut self.item(&value)?.content
                else {
                    return Err(invalid_stream());
                };
                if kind.ends_with(".delta") {
                    events.push(tool.delta(*block_index, text(&value, "delta")?)?);
                } else {
                    let arguments = text(&value, "arguments")?;
                    if tool.arguments.is_empty() && !arguments.is_empty() {
                        events.push(tool.delta(*block_index, arguments)?);
                    }
                    if arguments != tool.arguments {
                        return Err(invalid_stream());
                    }
                    events.extend(tool.end(*block_index)?);
                }
            }
            "response.reasoning_summary_text.delta"
            | "response.reasoning_summary_text.done"
            | "response.reasoning_summary_part.added"
            | "response.reasoning_summary_part.done" => {
                let item = self.item(&value)?;
                let ItemContent::Reasoning { block_index, parts } = &mut item.content else {
                    return Err(invalid_stream());
                };
                let i = index(&value, "summary_index")? as usize;
                let added = kind == "response.reasoning_summary_part.added";
                if i == parts.len() && i < 1024 && parts.last().is_none_or(|p| p.closed) {
                    parts.push(Summary {
                        wrapped: added,
                        ..Default::default()
                    });
                } else if added {
                    return Err(invalid_stream());
                }
                let part = parts
                    .get_mut(i)
                    .filter(|p| !p.closed)
                    .ok_or_else(invalid_stream)?;
                if added || kind == "response.reasoning_summary_part.done" {
                    if !part.wrapped
                        || part.text_done == added
                        || text(&value["part"], "type")? != "summary_text"
                        || text(&value["part"], "text")? != part.text
                    {
                        return Err(invalid_stream());
                    }
                    part.closed = !added;
                    return Ok(events);
                }
                if part.text_done {
                    return Err(invalid_stream());
                }
                if kind == "response.reasoning_summary_text.done" {
                    if text(&value, "text")? != part.text {
                        return Err(invalid_stream());
                    }
                    part.text_done = true;
                    part.closed = !part.wrapped;
                    return Ok(events);
                }
                let accumulated = &mut part.text;
                let delta = text(&value, "delta")?;
                if accumulated.len() + delta.len() > 8 * 1024 * 1024 {
                    return Err(invalid_stream());
                }
                accumulated.push_str(delta);
                if !delta.is_empty() {
                    events.push(StreamEvent::ReasoningDelta {
                        block_index: *block_index,
                        text: delta.to_owned(),
                    });
                }
            }
            "response.content_part.done" => {
                let content_index = index(&value, "content_index")?;
                let ItemContent::Message(parts) = &mut self.item(&value)?.content else {
                    return Err(invalid_stream());
                };
                let part = parts.get(&content_index).ok_or_else(invalid_stream)?;
                if !part.ended
                    || text(&value["part"], "type")? != "output_text"
                    || text(&value["part"], "text")? != part.text
                    || value["part"]["annotations"]
                        .as_array()
                        .is_some_and(|values| !values.is_empty())
                {
                    return Err(unsupported());
                }
            }
            "response.output_item.done" => {
                let item = self
                    .items
                    .get_mut(&index(&value, "output_index")?)
                    .ok_or_else(invalid_stream)?;
                if item.ended {
                    return Err(invalid_stream());
                }
                item.validate(&value["item"])?;
                item.ended = true;
            }
            "response.completed" | "response.incomplete" => {
                let response = &value["response"];
                let expected_status = if kind == "response.completed" {
                    "completed"
                } else {
                    "incomplete"
                };
                if text(response, "status")? != expected_status
                    || self.items.values().any(|item| !item.ended)
                {
                    return Err(invalid_stream());
                }
                let output = response["output"].as_array().ok_or_else(invalid_stream)?;
                if output.len() != self.items.len() {
                    return Err(invalid_stream());
                }
                for (output_index, output) in output.iter().enumerate() {
                    let item = self
                        .items
                        .get(&(output_index as u32))
                        .ok_or_else(invalid_stream)?;
                    item.validate(output)?;
                }
                let reason = if kind == "response.incomplete" {
                    finish_reason(text(&response["incomplete_details"], "reason")?)?
                } else if self
                    .items
                    .values()
                    .any(|item| matches!(item.content, ItemContent::Tool { .. }))
                {
                    FinishReason::ToolUse
                } else {
                    FinishReason::Stop
                };
                let input_tokens = counter(&response["usage"], "input_tokens")?;
                let cached_input_tokens = response["usage"]
                    .pointer("/input_tokens_details/cached_tokens")
                    .filter(|value| !value.is_null())
                    .map(|_| counter(&response["usage"]["input_tokens_details"], "cached_tokens"))
                    .transpose()?
                    .unwrap_or(0)
                    .min(input_tokens);
                let output_tokens = counter(&response["usage"], "output_tokens")?;
                events.push(StreamEvent::Usage(Usage {
                    input_tokens,
                    output_tokens,
                    reasoning_tokens: crate::transport::reasoning_tokens(
                        &response["usage"]["output_tokens_details"],
                        output_tokens,
                    )?,
                    cached_input_tokens,
                    cache_write_tokens: 0,
                }));
                events.push(StreamEvent::Finished(reason));
            }
            _ => return Err(unsupported()),
        }
        Ok(events)
    }
}
