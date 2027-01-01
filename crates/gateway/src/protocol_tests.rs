use std::collections::BTreeMap;

use accordcode_domain::{ApiProtocol, ErrorKind, FinishReason, Result, StreamEvent, Usage};
use serde_json::{Value, json};

use crate::{
    sse::SseDecoder,
    transport::{Decoder, invalid_stream},
};

const FIXTURES: [(ApiProtocol, &str); 3] = [
    (
        ApiProtocol::AnthropicMessages,
        include_str!("../../../tests/fixtures/protocols/anthropic.sse"),
    ),
    (
        ApiProtocol::OpenAiChatCompletions,
        include_str!("../../../tests/fixtures/protocols/openai_chat.sse"),
    ),
    (
        ApiProtocol::OpenAiResponses,
        include_str!("../../../tests/fixtures/protocols/openai_responses.sse"),
    ),
];

fn decode<'chunk>(
    protocol: ApiProtocol,
    chunks: impl IntoIterator<Item = &'chunk [u8]>,
) -> (Vec<StreamEvent>, Result<()>) {
    let mut events = Vec::new();
    let result = (|| {
        let mut sse = SseDecoder::default();
        let mut decoder = Decoder::new(protocol);
        for chunk in chunks {
            for frame in sse.push(chunk) {
                for event in decoder.push(&frame?)? {
                    let done = matches!(event, StreamEvent::Finished(_));
                    events.push(event);
                    if done {
                        return Ok(());
                    }
                }
            }
        }
        sse.eof()?;
        Err(invalid_stream())
    })();
    (events, result)
}

fn check_output(protocol: ApiProtocol, events: &[StreamEvent]) {
    let mut text = String::new();
    let mut tools = BTreeMap::new();
    for event in events {
        match event {
            StreamEvent::TextDelta { text: delta, .. } => text.push_str(delta),
            StreamEvent::ToolStart {
                block_index,
                id,
                name,
            } => {
                assert!(
                    tools
                        .insert(
                            *block_index,
                            (id.clone(), name.clone(), String::new(), false)
                        )
                        .is_none()
                );
            }
            StreamEvent::ToolInputDelta {
                block_index,
                partial_json,
            } => {
                let tool = tools.get_mut(block_index).unwrap();
                assert!(!tool.3);
                tool.2.push_str(partial_json);
            }
            StreamEvent::ToolEnd { block_index } => {
                let tool = tools.get_mut(block_index).unwrap();
                assert!(!tool.3);
                tool.3 = true;
            }
            _ => {}
        }
    }
    assert_eq!(text, "Привет 🌍");
    assert_eq!(tools.len(), 2);
    let calls: BTreeMap<_, _> = tools
        .into_values()
        .map(|(id, name, arguments, ended)| {
            assert!(ended);
            (
                id,
                (name, serde_json::from_str::<Value>(&arguments).unwrap()),
            )
        })
        .collect();
    assert_eq!(
        calls["call_a"],
        ("weather".to_owned(), json!({"city": "Москва"}))
    );
    assert_eq!(calls["call_b"], ("clock".to_owned(), json!({})));
    let (cached_input_tokens, cache_write_tokens) = if protocol == ApiProtocol::AnthropicMessages {
        (3, 2)
    } else {
        (0, 0)
    };
    assert_eq!(
        &events[events.len() - 2..],
        &[
            StreamEvent::Usage(Usage {
                input_tokens: 9,
                output_tokens: 7,
                cached_input_tokens,
                reasoning_tokens: None,
                cache_write_tokens,
            }),
            StreamEvent::Finished(FinishReason::ToolUse)
        ]
    );
}

#[test]
fn all_protocols_preserve_tools_usage_and_every_byte_boundary() {
    for (protocol, fixture) in FIXTURES {
        let bytes = fixture.as_bytes();
        let (expected, result) = decode(protocol, [bytes]);
        result.unwrap();
        check_output(protocol, &expected);
        for split in 0..=bytes.len() {
            let (events, result) = decode(protocol, [&bytes[..split], &bytes[split..]]);
            result.unwrap();
            assert_eq!(events, expected, "{protocol:?}, split {split}");
        }
        let (events, result) = decode(protocol, bytes.chunks(1));
        result.unwrap();
        assert_eq!(events, expected);
        for separator in ["\r\n", "\r"] {
            let crlf = fixture.replace('\n', separator);
            let (events, result) = decode(protocol, crlf.as_bytes().chunks(7));
            result.unwrap();
            assert_eq!(events, expected);
        }
    }
}

#[test]
fn unfinished_streams_json_and_utf8_fail_without_finished() {
    for (protocol, fixture) in FIXTURES {
        let last_event = fixture.trim_end().rfind("\n\n").unwrap();
        for bytes in [
            &fixture.as_bytes()[..last_event + 2],
            b"data: {\n\n",
            b"data: {\"text\":\"\xf0\x9f",
        ] {
            let (events, result) = decode(protocol, bytes.chunks(1));
            assert!(result.is_err());
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, StreamEvent::Finished(_)))
            );
        }
    }
}

#[test]
fn valid_events_before_bad_utf8_are_independent_of_chunk_boundaries() {
    let bytes =
        b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"first\"}}]}\n\ndata: \xff\n\n";
    let expected = vec![StreamEvent::TextDelta {
        block_index: 0,
        text: "first".to_owned(),
    }];
    for split in 0..=bytes.len() {
        let (events, result) = decode(
            ApiProtocol::OpenAiChatCompletions,
            [&bytes[..split], &bytes[split..]],
        );
        assert!(result.is_err());
        assert_eq!(events, expected);
    }
}

#[test]
fn unsupported_capabilities_and_provider_errors_are_explicit() {
    for (protocol, payload) in [
        (
            ApiProtocol::AnthropicMessages,
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"content\":[],\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"redacted_thinking\"}}\n\n",
        ),
        (
            ApiProtocol::OpenAiChatCompletions,
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"refusal\":\"no\"}}]}\n\n",
        ),
        (
            ApiProtocol::OpenAiResponses,
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"reason\",\"type\":\"reasoning\"}}\n\n",
        ),
    ] {
        assert_eq!(
            decode(protocol, [payload.as_bytes()]).1.unwrap_err().kind,
            ErrorKind::Unsupported
        );
    }
    for (protocol, payload) in [
        (
            ApiProtocol::AnthropicMessages,
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"dummy-private-key\"}}\n\n",
        ),
        (
            ApiProtocol::OpenAiChatCompletions,
            "data: {\"error\":{\"message\":\"dummy-private-key\"}}\n\n",
        ),
        (
            ApiProtocol::OpenAiResponses,
            "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"error\":\"dummy-private-key\"}}\n\n",
        ),
    ] {
        let error = decode(protocol, [payload.as_bytes()]).1.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Transport);
        assert!(!error.message.contains("dummy-private-key"));
    }
}

#[test]
fn anthropic_stream_emits_thinking_and_ignores_signature_delta() {
    let stream = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"content\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"plan\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    let (events, result) = decode(ApiProtocol::AnthropicMessages, [stream.as_bytes()]);
    result.unwrap();
    assert_eq!(
        events,
        vec![
            StreamEvent::ReasoningDelta {
                block_index: 0,
                text: "plan".to_owned()
            },
            StreamEvent::TextDelta {
                block_index: 1,
                text: "Hi".to_owned()
            },
            StreamEvent::Usage(Usage {
                input_tokens: 1,
                output_tokens: 2,
                cached_input_tokens: 0,
                reasoning_tokens: None,
                cache_write_tokens: 0
            }),
            StreamEvent::Finished(FinishReason::Stop),
        ]
    );
}

#[test]
fn chat_stream_emits_reasoning_and_accepts_repeated_identical_usage() {
    let stream = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"internal\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n\n",
        "data: [DONE]\n\n",
    );
    let (events, result) = decode(ApiProtocol::OpenAiChatCompletions, [stream.as_bytes()]);
    result.unwrap();
    assert_eq!(
        events,
        vec![
            StreamEvent::ReasoningDelta {
                block_index: 0,
                text: "internal".to_owned()
            },
            StreamEvent::TextDelta {
                block_index: 0,
                text: "Hello".to_owned()
            },
            StreamEvent::Usage(Usage {
                input_tokens: 3,
                output_tokens: 1,
                cached_input_tokens: 0,
                reasoning_tokens: None,
                cache_write_tokens: 0
            }),
            StreamEvent::Finished(FinishReason::Stop),
        ]
    );
    let conflicting = stream.replace(
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":1}}",
    );
    assert!(
        decode(ApiProtocol::OpenAiChatCompletions, [conflicting.as_bytes()])
            .1
            .is_err()
    );
}

#[test]
fn duplicate_tool_ids_bad_arguments_and_missing_usage_fail() {
    for (protocol, fixture) in FIXTURES {
        for damaged in [
            fixture.replace("call_b", "call_a"),
            fixture.replace("сква\\\"}", "сква"),
        ] {
            assert!(decode(protocol, [damaged.as_bytes()]).1.is_err());
        }
    }
    let chat = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let (events, result) = decode(ApiProtocol::OpenAiChatCompletions, [chat.as_bytes()]);
    result.unwrap();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamEvent::Usage(_)))
    );
    let responses = FIXTURES[2]
        .1
        .replace("\"sequence_number\":3", "\"sequence_number\":2");
    assert!(
        decode(ApiProtocol::OpenAiResponses, [responses.as_bytes()])
            .1
            .is_err()
    );
}

#[test]
fn responses_validate_final_aggregate_and_normalize_token_limit() {
    for inconsistent in [false, true] {
        let mut decoder = Decoder::new(ApiProtocol::OpenAiResponses);
        let frames = SseDecoder::default().push(FIXTURES[2].1.as_bytes());
        let mut last = Vec::new();
        for frame in frames {
            let mut frame = frame.unwrap();
            if frame.event == "response.completed" {
                let mut value: Value = serde_json::from_str(&frame.data).unwrap();
                if inconsistent {
                    value["response"]["output"][0]["content"][0]["text"] = json!("different text");
                    frame.data = value.to_string();
                    assert!(decoder.push(&frame).is_err());
                    break;
                }
                frame.event = "response.incomplete".to_owned();
                value["type"] = json!(frame.event);
                value["response"]["status"] = json!("incomplete");
                value["response"]["incomplete_details"] = json!({"reason": "max_output_tokens"});
                frame.data = value.to_string();
            }
            last = decoder.push(&frame).unwrap();
        }
        if !inconsistent {
            assert_eq!(
                last.last(),
                Some(&StreamEvent::Finished(FinishReason::Length))
            );
        }
    }
}

#[test]
fn tool_error_results_are_encoded_for_every_protocol() {
    use accordcode_domain::{
        ContentBlock, Message, MessageRole, ModelRef, NormalizedRequest, RequestLimits,
    };
    use serde_json::json;
    let request = NormalizedRequest {
        model: ModelRef {
            connection_id: accordcode_domain::ConnectionId::try_from("conn-test".to_owned())
                .unwrap(),
            model_id: "dummy-model".to_owned(),
        },
        system: None,
        messages: vec![
            Message {
                role: MessageRole::User,
                content: vec![ContentBlock::Text {
                    text: "run it".to_owned(),
                }],
            },
            Message {
                role: MessageRole::Assistant,
                content: vec![ContentBlock::ToolUse {
                    id: "call_1".to_owned(),
                    name: "bash".to_owned(),
                    input: json!({"command": "echo hi"}),
                }],
            },
            Message {
                role: MessageRole::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "call_1".to_owned(),
                    content: "Permission denied".to_owned(),
                    is_error: true,
                }],
            },
        ],
        tools: vec![],
        limits: RequestLimits {
            max_output_tokens: 100,
            timeout_ms: 1000,
        },
        temperature: None,
        reasoning_effort: Default::default(),
    };
    assert!(crate::transport::validate(&request, ApiProtocol::OpenAiChatCompletions).is_ok());
    let chat = crate::openai_chat::body(&request).unwrap();
    assert_eq!(chat["messages"][2]["role"], "tool");
    assert_eq!(chat["messages"][2]["content"], "Error: Permission denied");
    let responses = crate::openai_responses::body(&request).unwrap();
    assert_eq!(responses["input"][2]["type"], "function_call_output");
    assert_eq!(responses["input"][2]["output"], "Error: Permission denied");
    for target in [None, Some("other")] {
        assert!(
            crate::anthropic::body_with_cache(&request, target)
                .unwrap()
                .get("cache_control")
                .is_none()
        );
    }
    let anthropic = crate::anthropic::body_with_cache(&request, Some("conn-test")).unwrap();
    assert_eq!(
        anthropic["cache_control"],
        serde_json::json!({"type":"ephemeral","ttl":"5m"})
    );
    assert_eq!(anthropic["messages"][2]["content"][0]["is_error"], true);
    assert!(chat.get("reasoning_effort").is_none());
    assert!(responses.get("reasoning").is_none());
    assert!(anthropic.get("thinking").is_none());
    let mut reasoning_request = request.clone();
    reasoning_request.reasoning_effort = accordcode_domain::ReasoningEffort::High;
    reasoning_request.model.model_id = "unknown-model".to_owned();
    assert!(
        crate::openai_chat::body(&reasoning_request)
            .unwrap()
            .get("reasoning_effort")
            .is_none()
    );
    assert!(
        crate::openai_responses::body(&reasoning_request)
            .unwrap()
            .get("reasoning")
            .is_none()
    );
    assert!(
        crate::anthropic::body(&reasoning_request)
            .unwrap()
            .get("thinking")
            .is_none()
    );
    reasoning_request.model.model_id = "o3".to_owned();
    assert_eq!(
        crate::openai_chat::body(&reasoning_request).unwrap()["reasoning_effort"],
        "high"
    );
    assert_eq!(
        crate::openai_responses::body(&reasoning_request).unwrap()["reasoning"]["effort"],
        "high"
    );
    let mut image_request = request.clone();
    image_request.messages = vec![Message {
        role: MessageRole::User,
        content: vec![
            ContentBlock::Text {
                text: "Describe".into(),
            },
            ContentBlock::Image {
                media_type: "image/png".into(),
                data: "aGVsbG8=".into(),
            },
        ],
    }];
    assert!(crate::transport::validate(&image_request, ApiProtocol::OpenAiChatCompletions).is_ok());
    let chat = crate::openai_chat::body(&image_request).unwrap();
    assert_eq!(
        chat["messages"][0]["content"][1]["image_url"]["url"],
        "data:image/png;base64,aGVsbG8="
    );
    let responses = crate::openai_responses::body(&image_request).unwrap();
    assert_eq!(
        responses["input"][1]["content"][0]["image_url"],
        "data:image/png;base64,aGVsbG8="
    );
    let anthropic = crate::anthropic::body(&image_request).unwrap();
    assert_eq!(
        anthropic["messages"][0]["content"][1]["source"]["data"],
        "aGVsbG8="
    );
}

#[test]
fn chat_and_responses_usage_preserve_cached_input_tokens_and_reasoning() {
    let chat = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":5,\"prompt_tokens_details\":{\"cached_tokens\":80},\"completion_tokens_details\":{\"reasoning_tokens\":3}}}\n\n",
        "data: [DONE]\n\n",
    );
    let (events, result) = decode(ApiProtocol::OpenAiChatCompletions, [chat.as_bytes()]);
    result.unwrap();
    assert!(events.contains(&StreamEvent::Usage(Usage {
        input_tokens: 100,
        output_tokens: 5,
        cached_input_tokens: 80,
        reasoning_tokens: Some(3),
        cache_write_tokens: 0,
    })));
    for value in ["6", "-1", "1.5"] {
        let invalid = chat.replace(
            r#""reasoning_tokens":3"#,
            &format!(r#""reasoning_tokens":{value}"#),
        );
        assert!(
            decode(ApiProtocol::OpenAiChatCompletions, [invalid.as_bytes()])
                .1
                .is_err()
        );
    }
    let deepseek = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":5,\"prompt_cache_hit_tokens\":60,\"prompt_cache_miss_tokens\":40}}\n\n",
        "data: [DONE]\n\n",
    );
    let (events, result) = decode(ApiProtocol::OpenAiChatCompletions, [deepseek.as_bytes()]);
    result.unwrap();
    assert!(events.contains(&StreamEvent::Usage(Usage {
        input_tokens: 100,
        output_tokens: 5,
        cached_input_tokens: 60,
        reasoning_tokens: None,
        cache_write_tokens: 0,
    })));
    let responses = concat!(
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r\",\"status\":\"in_progress\"},\"sequence_number\":0}\n\n",
        "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"msg\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[]},\"sequence_number\":1}\n\n",
        "event: response.content_part.added\ndata: {\"type\":\"response.content_part.added\",\"output_index\":0,\"item_id\":\"msg\",\"content_index\":0,\"part\":{\"type\":\"output_text\",\"text\":\"\",\"annotations\":[]},\"sequence_number\":2}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"item_id\":\"msg\",\"content_index\":0,\"delta\":\"ok\",\"sequence_number\":3}\n\n",
        "event: response.output_text.done\ndata: {\"type\":\"response.output_text.done\",\"output_index\":0,\"item_id\":\"msg\",\"content_index\":0,\"text\":\"ok\",\"sequence_number\":4}\n\n",
        "event: response.content_part.done\ndata: {\"type\":\"response.content_part.done\",\"output_index\":0,\"item_id\":\"msg\",\"content_index\":0,\"part\":{\"type\":\"output_text\",\"text\":\"ok\",\"annotations\":[]},\"sequence_number\":5}\n\n",
        "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"msg\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\",\"annotations\":[]}]},\"sequence_number\":6}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\",\"status\":\"completed\",\"output\":[{\"id\":\"msg\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\",\"annotations\":[]}]}],\"usage\":{\"input_tokens\":100,\"output_tokens\":5,\"input_tokens_details\":{\"cached_tokens\":70},\"output_tokens_details\":{\"reasoning_tokens\":3}}},\"sequence_number\":7}\n\n",
    );
    let (events, result) = decode(ApiProtocol::OpenAiResponses, [responses.as_bytes()]);
    result.unwrap();
    assert!(events.contains(&StreamEvent::Usage(Usage {
        input_tokens: 100,
        output_tokens: 5,
        cached_input_tokens: 70,
        reasoning_tokens: Some(3),
        cache_write_tokens: 0,
    })));
}

#[test]
fn responses_streams_reasoning_summary_without_exposing_encrypted_reasoning() {
    let stream = concat!(
        "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"reasoning_1\",\"type\":\"reasoning\",\"summary\":[]}}\n\n",
        "event: response.reasoning_summary_text.delta\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"output_index\":0,\"item_id\":\"reasoning_1\",\"summary_index\":0,\"delta\":\"brief thought\"}\n\n",
        "event: response.reasoning_summary_text.done\ndata: {\"type\":\"response.reasoning_summary_text.done\",\"output_index\":0,\"item_id\":\"reasoning_1\",\"summary_index\":0,\"text\":\"brief thought\"}\n\n",
        "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"reasoning_1\",\"type\":\"reasoning\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"brief thought\"}],\"encrypted_content\":\"private-ciphertext\"}}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"id\":\"reasoning_1\",\"type\":\"reasoning\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"brief thought\"}],\"encrypted_content\":\"private-ciphertext\"}],\"usage\":{\"input_tokens\":2,\"output_tokens\":1}}}\n\n",
    );
    let (events, result) = decode(ApiProtocol::OpenAiResponses, [stream.as_bytes()]);
    let wrapped=stream.replace("event: response.reasoning_summary_text.delta", "data: {\"type\":\"response.reasoning_summary_part.added\",\"output_index\":0,\"item_id\":\"reasoning_1\",\"summary_index\":0,\"part\":{\"type\":\"summary_text\",\"text\":\"\"}}\n\nevent: response.reasoning_summary_text.delta").replace("event: response.output_item.done", "data: {\"type\":\"response.reasoning_summary_part.done\",\"output_index\":0,\"item_id\":\"reasoning_1\",\"summary_index\":0,\"part\":{\"type\":\"summary_text\",\"text\":\"brief thought\"}}\n\nevent: response.output_item.done");
    let (wrapped_events, wrapped_result) =
        decode(ApiProtocol::OpenAiResponses, wrapped.as_bytes().chunks(1));
    wrapped_result.unwrap();
    assert_eq!(wrapped_events, events);
    result.unwrap();
    assert_eq!(
        events,
        vec![
            StreamEvent::ReasoningDelta {
                block_index: 0,
                text: "brief thought".to_owned(),
            },
            StreamEvent::Usage(Usage {
                input_tokens: 2,
                output_tokens: 1,
                cached_input_tokens: 0,
                reasoning_tokens: None,
                cache_write_tokens: 0,
            }),
            StreamEvent::Finished(FinishReason::Stop),
        ]
    );
}

#[test]
fn streaming_read_deadline_separates_first_token_idle_and_request_limits() {
    use std::time::Duration;
    use tokio::time::Instant;

    let start = Instant::now();
    let total = start + Duration::from_secs(90);
    assert_eq!(
        crate::transport::stream_read_deadline(total, start + Duration::from_secs(30), None),
        (
            start + Duration::from_secs(30),
            "First provider token timed out"
        )
    );
    assert_eq!(
        crate::transport::stream_read_deadline(
            total,
            start + Duration::from_secs(30),
            Some(start + Duration::from_secs(62)),
        ),
        (start + Duration::from_secs(62), "Provider stream stalled")
    );
    assert_eq!(
        crate::transport::stream_read_deadline(
            start + Duration::from_secs(10),
            start + Duration::from_secs(30),
            Some(start + Duration::from_secs(62)),
        ),
        (start + Duration::from_secs(10), "Model request timed out")
    );
}

#[test]
fn chat_tools_stream_before_finish_and_count_cache_writes() {
    let partial = FIXTURES[1]
        .1
        .split("data: {\"choices\":[{\"index\":0,\"delta\":{},")
        .next()
        .unwrap();
    let (events, result) = decode(FIXTURES[1].0, [partial.as_bytes()]);
    assert!(result.is_err());
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, StreamEvent::ToolStart { .. }))
            .count(),
        2
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamEvent::ToolEnd { .. }))
    );
    let fixture = FIXTURES[1].1.replace(
        "\"prompt_tokens\":9",
        "\"prompt_tokens\":9,\"prompt_tokens_details\":{\"cache_write_tokens\":2}",
    );
    let (events, result) = decode(FIXTURES[1].0, [fixture.as_bytes()]);
    result.unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e,StreamEvent::Usage(u) if u.cache_write_tokens==2))
    );
}

#[test]
fn arguments_before_identity_and_nested_duplicates() {
    for (arguments, valid) in [
        (r#"{"path":"🌔","flags":[1,true,null,1.5,-1]}"#, true),
        (r#"{"edits":[{"path":"a","p\u0061th":"b"}]}"#, false),
        (r#"{"command":"one","command":"two"}"#, false),
        ("[]", false),
    ] {
        let mut wire = String::new();
        for call in [
            json!({"index":4,"function":{"arguments":arguments}}),
            json!({"index":4,"id":"exact_","function":{"name":"read_"}}),
            json!({"index":4,"id":"7","function":{"name":"file"}}),
        ] {
            let frame = json!({"choices":[{"index":0,"delta":{"tool_calls":[call]}}]});
            wire.push_str(&format!("data: {frame}\n\n"));
        }
        wire.push_str("data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n");
        let (events, result) = decode(FIXTURES[1].0, wire.as_bytes().chunks(1));
        assert_eq!(result.is_ok(), valid);
        if valid {
            assert!(
                matches!(&events[..],[StreamEvent::ToolStart{id,name,block_index:5},StreamEvent::ToolInputDelta{partial_json,..},StreamEvent::ToolEnd{..},StreamEvent::Finished(FinishReason::ToolUse)] if id=="exact_7" && name=="read_file" && partial_json==arguments)
            );
        }
    }
}
