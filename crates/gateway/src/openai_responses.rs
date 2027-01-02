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

const TOOL_NAMESPACE: &str = "accordcode";

fn valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// The direct ChatGPT plan preview disallows API-specific limits, sampling
/// options and hosted tools. Replay text and local calls through the same
/// namespace; the local runner still dispatches the original tool names.
pub(crate) fn plan_body(request: &NormalizedRequest) -> Result<Value> {
    let mut body = body(request)?;
    let fields = body.as_object_mut().ok_or_else(invalid_stream)?;
    fields.remove("max_output_tokens");
    fields.remove("temperature");
    if let Some(tools) = fields.get_mut("tools") {
        if request
            .tools
            .iter()
            .any(|tool| !valid_tool_name(&tool.name))
        {
            return Err(unsupported());
        }
        let inner = std::mem::take(tools);
        *tools = json!([{"type":"namespace", "name":TOOL_NAMESPACE,
            "description":"AccordCode local tools", "tools":inner}]);
    }
    for item in fields
        .get_mut("input")
        .and_then(Value::as_array_mut)
        .ok_or_else(invalid_stream)?
    {
        if item["type"] == "function_call" {
            if !item["name"].as_str().is_some_and(valid_tool_name) {
                return Err(unsupported());
            }
            item["namespace"] = json!(TOOL_NAMESPACE);
        }
    }
    Ok(body)
}

// The Plan stream may include documented citation metadata alongside text.
// This client renders the plain output text; it never uses annotation data to
// make a request, read a file, run a tool, or grant permission.
fn plan_annotation(value: &Value) -> bool {
    value.is_null()
        || value.as_object().is_some_and(|object| {
            object.len() <= 16
                && matches!(
                    value.get("type").and_then(Value::as_str),
                    Some(
                        "file_citation" | "url_citation" | "container_file_citation" | "file_path"
                    )
                )
                && object.values().all(|field| match field {
                    Value::String(value) => value.len() <= 8192,
                    Value::Number(_) | Value::Null | Value::Bool(_) => true,
                    _ => false,
                })
        })
}

fn annotations_supported(part: &Value, plan: bool) -> bool {
    match part.get("annotations") {
        None | Some(Value::Null) => true,
        Some(Value::Array(values)) => {
            values.is_empty()
                || (plan && values.len() <= 1024 && values.iter().all(plan_annotation))
        }
        Some(_) => false,
    }
}

fn plan_unsupported_at(stage: &'static str) -> accordcode_domain::AccordError {
    let mut error = unsupported();
    error.message = format!(
        "ChatGPT plan unsupported Responses event or shape at {stage}. No automatic replay."
    );
    error
}

// Only ignore unknown metadata events that cannot introduce or modify any of
// the output items. A validated response.completed is still mandatory, and
// all output items, texts, usage and local function calls are checked there.
fn plan_inert_event(kind: &str, value: &Value) -> bool {
    kind.starts_with("response.")
        && kind.len() <= 80
        && kind
            .bytes()
            .all(|b| b.is_ascii_lowercase() || matches!(b, b'.' | b'_'))
        && ![
            "error",
            "fail",
            "incomplete",
            "cancel",
            "refusal",
            "tool",
            "call",
            "output",
            "content",
            "reasoning",
            "done",
            "complete",
        ]
        .iter()
        .any(|part| kind.contains(part))
        && ![
            "item",
            "item_id",
            "output_index",
            "content_index",
            "delta",
            "text",
            "error",
            "arguments",
            "name",
            "call_id",
            "response",
        ]
        .iter()
        .any(|field| value.get(*field).is_some())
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
    fn validate(&self, value: &Value, plan: bool) -> Result<()> {
        if text(value, "id")? != self.id {
            return Err(invalid_stream());
        }
        match &self.content {
            ItemContent::Tool { tool, .. } => {
                if text(value, "type")? != "function_call"
                    || (plan && value["namespace"].as_str() != Some(TOOL_NAMESPACE))
                {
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
                        || !annotations_supported(final_part, plan)
                    {
                        return Err(if plan {
                            plan_unsupported_at("final message content")
                        } else {
                            unsupported()
                        });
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
    plan: bool,
}

impl Decoder {
    pub(crate) fn plan() -> Self {
        Self {
            plan: true,
            ..Default::default()
        }
    }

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
                if self.plan {
                    let code = value
                        .pointer("/response/error/code")
                        .or_else(|| value.pointer("/error/code"))
                        .or_else(|| value.get("code"))
                        .and_then(Value::as_str);
                    return Err(crate::probe::plan_stream_error(code));
                }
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
                            return Err(if self.plan {
                                plan_unsupported_at("message item start")
                            } else {
                                unsupported()
                            });
                        }
                        ItemContent::Message(BTreeMap::new())
                    }
                    "function_call" => {
                        if self.plan
                            && (item["namespace"].as_str() != Some(TOOL_NAMESPACE)
                                || !item["name"].as_str().is_some_and(valid_tool_name))
                        {
                            return Err(plan_unsupported_at("function namespace"));
                        }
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
                            return Err(if self.plan {
                                plan_unsupported_at("reasoning item start")
                            } else {
                                unsupported()
                            });
                        }
                        ItemContent::Reasoning {
                            block_index: self.block()?,
                            parts: Vec::new(),
                        }
                    }
                    _ => {
                        return Err(if self.plan {
                            plan_unsupported_at("output item type")
                        } else {
                            unsupported()
                        });
                    }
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
            "response.output_text.annotation.added" if self.plan => {
                let content_index = index(&value, "content_index")?;
                let annotation_index = index(&value, "annotation_index")?;
                let ItemContent::Message(parts) = &mut self.item(&value)?.content else {
                    return Err(invalid_stream());
                };
                if annotation_index >= 1024
                    || !parts.contains_key(&content_index)
                    || !plan_annotation(&value["annotation"])
                {
                    return Err(plan_unsupported_at("output text annotation"));
                }
            }
            "response.reasoning_text.delta" | "response.reasoning_text.done" if self.plan => {
                let content_index = index(&value, "content_index")?;
                if content_index >= 1024
                    || !matches!(&self.item(&value)?.content, ItemContent::Reasoning { .. })
                {
                    return Err(invalid_stream());
                }
                // Raw reasoning is not normalized or persisted; supported public
                // summaries still use the existing reasoning summary events.
                let field = if kind.ends_with(".delta") {
                    "delta"
                } else {
                    "text"
                };
                let _ = text(&value, field)?;
            }
            "response.content_part.added" => {
                let content_index = index(&value, "content_index")?;
                let part = &value["part"];
                if text(part, "type")? != "output_text"
                    || !text(part, "text")?.is_empty()
                    || !annotations_supported(part, self.plan)
                {
                    return Err(if self.plan {
                        plan_unsupported_at("content part start")
                    } else {
                        unsupported()
                    });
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
                    || !annotations_supported(&value["part"], self.plan)
                {
                    return Err(if self.plan {
                        plan_unsupported_at("content part completion")
                    } else {
                        unsupported()
                    });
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
                item.validate(&value["item"], self.plan)?;
                item.ended = true;
            }
            "response.completed" | "response.incomplete" => {
                if self.plan && kind == "response.incomplete" {
                    return Err(failure(
                        "ChatGPT plan response incomplete; no completion received",
                    ));
                }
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
                    item.validate(output, self.plan)?;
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
            _ if self.plan && plan_inert_event(kind, &value) => {}
            _ if self.plan => {
                return Err(plan_unsupported_at("unknown or unsupported output event"));
            }
            _ => return Err(unsupported()),
        }
        Ok(events)
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;
    use crate::sse::SseDecoder;
    use accordcode_domain::{Message, MessageRole, ModelRef, RequestLimits, ToolDefinition};

    #[test]
    fn plan_body_excludes_preview_forbidden_fields_and_namespaces_tools() {
        let request = NormalizedRequest {
            model: ModelRef {
                connection_id: "account-a".to_owned().try_into().unwrap(),
                model_id: "model-from-account-a".into(),
            },
            system: Some("instructions".into()),
            messages: vec![
                Message {
                    role: MessageRole::User,
                    content: vec![ContentBlock::Text {
                        text: "test".into(),
                    }],
                },
                Message {
                    role: MessageRole::Assistant,
                    content: vec![ContentBlock::ToolUse {
                        id: "call-a".into(),
                        name: "read_file".into(),
                        input: json!({"path":"note.txt"}),
                    }],
                },
                Message {
                    role: MessageRole::User,
                    content: vec![ContentBlock::ToolResult {
                        tool_use_id: "call-a".into(),
                        content: "contents".into(),
                        is_error: false,
                    }],
                },
            ],
            tools: vec![ToolDefinition {
                name: "read_file".into(),
                description: "Read file".into(),
                input_schema: json!({"type":"object"}),
            }],
            limits: RequestLimits {
                max_output_tokens: 400,
                timeout_ms: 1000,
            },
            temperature: Some(0.2),
            reasoning_effort: Default::default(),
        };
        let wire = plan_body(&request).unwrap();
        assert_eq!(wire["model"], "model-from-account-a");
        assert_eq!(wire["instructions"], "instructions");
        assert_eq!(wire["store"], false);
        assert_eq!(wire["stream"], true);
        assert!(wire["input"].is_array());
        for forbidden in [
            "background",
            "conversation",
            "max_output_tokens",
            "max_tool_calls",
            "metadata",
            "moderation",
            "multi_agent",
            "prompt",
            "prompt_cache_retention",
            "safety_identifier",
            "temperature",
            "top_logprobs",
            "top_p",
            "truncation",
            "user",
            "previous_response_id",
        ] {
            assert!(wire.get(forbidden).is_none());
        }
        assert_eq!(wire["tools"][0]["type"], "namespace");
        assert_eq!(wire["tools"][0]["name"], TOOL_NAMESPACE);
        assert_eq!(wire["tools"][0]["tools"][0]["name"], "read_file");
        assert_eq!(wire["input"][1]["namespace"], TOOL_NAMESPACE);
        assert_eq!(wire["input"][1]["name"], "read_file");
        assert_eq!(wire["input"][2]["call_id"], "call-a");
        // Ordinary OpenAI API requests still preserve sampling/output controls.
        assert_eq!(body(&request).unwrap()["max_output_tokens"], 400);
        assert!(body(&request).unwrap().get("temperature").is_some());
    }

    #[test]
    fn plan_sse_namespaced_tools_and_completed_event() {
        let source = include_str!("../../../tests/fixtures/protocols/openai_responses.sse")
            .replace(
                "\"type\":\"function_call\",",
                "\"type\":\"function_call\",\"namespace\":\"accordcode\",",
            );
        let mut sse = SseDecoder::default();
        let mut decoder = Decoder::plan();
        let mut events = Vec::new();
        for chunk in source.as_bytes().chunks(17) {
            for frame in sse.push(chunk) {
                events.extend(decoder.push(&frame.unwrap()).unwrap());
            }
        }
        assert!(
            events.iter().any(
                |event| matches!(event, StreamEvent::ToolStart { name, .. } if name=="weather")
            )
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::Finished(FinishReason::ToolUse)))
        );
    }

    #[test]
    fn plan_greeting_completes_despite_inert_metadata_and_annotations() {
        let frame = |value: Value| Frame {
            event: String::new(),
            data: value.to_string(),
        };
        let annotation = json!({"type":"url_citation","url":"https://example.com","title":"Example","start_index":0,"end_index":6});
        let part =
            json!({"type":"output_text","text":"Привет!","annotations":[annotation.clone()]});
        let item = json!({"id":"m","type":"message","role":"assistant","content":[part.clone()]});
        let events = [
            json!({"type":"response.created","response":{"id":"r","status":"in_progress"}}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"id":"m","type":"message","role":"assistant","content":[]}}),
            json!({"type":"response.content_part.added","output_index":0,"item_id":"m","content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}),
            json!({"type":"response.output_text.delta","output_index":0,"item_id":"m","content_index":0,"delta":"Привет!"}),
            json!({"type":"response.output_text.annotation.added","output_index":0,"item_id":"m","content_index":0,"annotation_index":0,"annotation":annotation}),
            json!({"type":"response.rate_limits.updated","rate_limits":[]}),
            json!({"type":"response.output_text.done","output_index":0,"item_id":"m","content_index":0,"text":"Привет!"}),
            json!({"type":"response.content_part.done","output_index":0,"item_id":"m","content_index":0,"part":part}),
            json!({"type":"response.output_item.done","output_index":0,"item":item.clone()}),
            json!({"type":"response.completed","response":{"id":"r","status":"completed","output":[item],"usage":{"input_tokens":8,"output_tokens":3}}}),
        ];
        let mut decoder = Decoder::plan();
        let mut result = Vec::new();
        for event in events {
            result.extend(decoder.push(&frame(event)).unwrap());
        }
        assert_eq!(result.iter().filter(|event| matches!(event, StreamEvent::TextDelta { text, .. } if text == "Привет!")).count(), 1);
        assert!(matches!(
            result.last(),
            Some(StreamEvent::Finished(FinishReason::Stop))
        ));
        assert!(
            result.iter().any(
                |e| matches!(e,StreamEvent::Usage(u) if u.input_tokens==8 && u.output_tokens==3)
            )
        );
        assert!(
            !result
                .iter()
                .any(|e| matches!(e, StreamEvent::ToolStart { .. }))
        );
    }

    #[test]
    fn plan_rejects_unknown_output_and_does_not_expose_raw_reasoning() {
        let frame = |value: Value| Frame {
            event: String::new(),
            data: value.to_string(),
        };
        assert!(
            Decoder::plan()
                .push(&frame(json!({"type":"response.unknown_tool_call"})))
                .is_err()
        );
        assert!(
            Decoder::plan()
                .push(&frame(
                    json!({"type":"response.unknown_info","item_id":"m"})
                ))
                .is_err()
        );
        let mut decoder = Decoder::plan();
        decoder.push(&frame(json!({"type":"response.output_item.added","output_index":0,"item":{"id":"r","type":"reasoning","summary":[]}}))).unwrap();
        let event = decoder.push(&frame(json!({"type":"response.reasoning_text.delta","output_index":0,"item_id":"r","content_index":0,"delta":"private reasoning"}))).unwrap();
        assert!(event.is_empty());
        assert!(decoder.push(&frame(json!({"type":"response.reasoning_text.done","output_index":0,"item_id":"r","content_index":0,"text":"private reasoning"}))).unwrap().is_empty());
    }

    #[test]
    fn plan_stream_rejects_incomplete_unauthorized_namespace_and_quota_failure() {
        let frame = |value: Value| Frame {
            event: String::new(),
            data: value.to_string(),
        };
        let mut decoder = Decoder::plan();
        let error=decoder.push(&frame(json!({"type":"response.failed","response":{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"secret"}}}))).unwrap_err();
        assert!(error.message.contains("429") && !error.message.contains("secret"));
        assert!(
            Decoder::plan()
                .push(&frame(json!({"type":"response.incomplete"})))
                .is_err()
        );
        let call = json!({"type":"response.output_item.added","output_index":0,"item":{"id":"a","type":"function_call","namespace":"untrusted","name":"read_file","arguments":"","call_id":"c"}});
        assert!(Decoder::plan().push(&frame(call)).is_err());
    }
}
