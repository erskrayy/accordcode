//! Exercise the desktop boundary against loopback only. The key deliberately
//! has no recognizable token prefix, so generic output redaction cannot hide a leak.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use accordcode_connections::FileConnectionStore;
use accordcode_domain::{
    ApiProtocol::{self, AnthropicMessages, OpenAiChatCompletions, OpenAiResponses},
    Auth, Cancellation, ClientProfile, FinishReason, ModelMetadata, Result, SecretRef, SecretStore,
    SecretValue,
};
use accordcode_providers::{Control, Event, Failure, Providers, Request, ToolPhase, UsageScope};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};

const KEY: &str = "fixture-8724-only";
const CHAT: &str = include_str!("../../../tests/fixtures/protocols/openai_chat.sse");
const RESPONSES: &str = include_str!("../../../tests/fixtures/protocols/openai_responses.sse");
const MESSAGES: &str = include_str!("../../../tests/fixtures/protocols/anthropic.sse");
const PARTIAL: &str =
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial \"}}]}\n\n";

#[derive(Default)]
struct Vault {
    reads: Arc<AtomicUsize>,
    values: Mutex<HashMap<SecretRef, Vec<u8>>>,
}

impl SecretStore for Vault {
    fn read(&self, reference: &SecretRef) -> Result<Option<SecretValue>> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.values
            .lock()
            .unwrap()
            .get(reference)
            .cloned()
            .map(SecretValue::from_bytes)
            .transpose()
    }
    fn write(&self, reference: &SecretRef, value: &SecretValue) -> Result<()> {
        self.values
            .lock()
            .unwrap()
            .insert(reference.clone(), value.expose().to_vec());
        Ok(())
    }
    fn delete(&self, reference: &SecretRef) -> Result<()> {
        self.values.lock().unwrap().remove(reference);
        Ok(())
    }
}

async fn check_request(socket: &mut TcpStream, protocol: ApiProtocol, expected: Option<&str>) {
    let (path, limit) = match protocol {
        OpenAiChatCompletions => ("/v1/chat/completions", "max_completion_tokens"),
        OpenAiResponses => ("/custom/v1/responses", "max_output_tokens"),
        AnthropicMessages => ("/v1/messages", "max_tokens"),
    };
    let mut reader = BufReader::new(socket);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut headers).await.unwrap() > 0);
    }
    let headers = headers.to_ascii_lowercase();
    assert!(headers.starts_with(&format!("post {path} http/1.1\r\n")));
    assert_eq!(headers.matches("user-agent:").count(), 1);
    if let Some(ua) = expected {
        assert!(
            headers
                .lines()
                .any(|line| line == format!("user-agent: {ua}"))
        );
    } else {
        assert!(headers.contains("user-agent: accordcode/"));
        for forbidden in [
            "originator:",
            "x-app:",
            "codex_cli_rs",
            "claude-cli",
            "opencode/",
        ] {
            assert!(!headers.contains(forbidden));
        }
    }
    assert!(headers.lines().any(|line| line == "x-test: private-header"));
    let credential = if protocol == AnthropicMessages {
        format!("x-api-key: {KEY}")
    } else {
        format!("authorization: bearer {KEY}")
    };
    assert_eq!(headers.matches(KEY).count(), 1);
    assert!(headers.lines().any(|line| line == credential));
    let len = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["model"], "local-model");
    assert_eq!(body["stream"], true);
    assert_eq!(body[limit], 32);
    assert!(!body.to_string().contains(KEY));
}

async fn run(
    protocol: ApiProtocol,
    replies: &[(u16, &str)],
    cancel_on_message: bool,
) -> Vec<Event> {
    run_with_saved_ua(protocol, replies, cancel_on_message, None).await
}

async fn run_with_saved_ua(
    protocol: ApiProtocol,
    replies: &[(u16, &str)],
    cancel_on_message: bool,
    saved_ua: Option<(&str, Option<&str>)>,
) -> Vec<Event> {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (profile, prefix) = match protocol {
        OpenAiChatCompletions => (ClientProfile::OpenCode, ""),
        OpenAiResponses => (ClientProfile::Codex, "/custom/v1/"),
        AnthropicMessages => (ClientProfile::ClaudeCode, "/v1"),
    };
    let vault = Vault::default();
    let reads = vault.reads.clone();
    let store = Arc::new(FileConnectionStore::open(dir.path().join("storage"), vault).unwrap());
    let mut saved = store
        .create(
            "mock".into(),
            format!("http://{}{prefix}", listener.local_addr().unwrap()),
            protocol,
            vec!["local-model".into()],
            &SecretValue::from_bytes(KEY.as_bytes().to_vec()).unwrap(),
        )
        .unwrap()
        .profile;
    saved.client_profile = profile;
    if let Some((value, _)) = saved_ua {
        saved.headers.insert("User-Agent".into(), value.into());
    }
    saved
        .headers
        .insert("x-test".into(), "private-header".into());
    store.save(&saved, None).unwrap();
    let providers = Providers::new(dir.path(), Some(store.clone())).unwrap();
    let before = reads.load(Ordering::Relaxed);
    assert_eq!(providers.discover().api[0].models[0].tools, None);
    store
        .set_model_override(
            &saved.id,
            "local-model",
            Some(ModelMetadata {
                tools: Some(true),
                vision: Some(false),
                max_output: Some(32),
                ..Default::default()
            }),
        )
        .unwrap();
    let catalog = providers.discover();
    assert_eq!(reads.load(Ordering::Relaxed), before);
    let entry = &catalog.api[0];
    assert!(catalog.store_available && entry.supported && entry.cancel);
    assert!(!entry.approvals && !entry.resume);
    assert_eq!(entry.auth, "stored_api_key");
    assert_eq!(entry.connection_id, saved.id);
    assert_eq!(entry.protocol, protocol);
    let model = &entry.models[0];
    assert_eq!(
        (model.tools, model.vision, model.max_output),
        (Some(true), Some(false), Some(32))
    );
    let metadata = serde_json::to_string(&catalog).unwrap();
    let Auth::ApiKey(reference) = &saved.auth else {
        unreachable!()
    };
    for withheld in [KEY, reference.as_str(), "private-header", "127.0.0.1"] {
        assert!(!metadata.contains(withheld));
    }

    let request: Request = serde_json::from_value(json!({"type":"api","request":{
        "model":{"connection_id":saved.id,"model_id":"local-model"},
        "messages":[{"role":"user","content":[{"type":"text","data":{"text":"hello"}}]}],
        "tools":[], "limits":{"max_output_tokens":100,"timeout_ms":3000}
    }}))
    .unwrap();
    let (tx, rx) = mpsc::channel(1);
    let mut events = vec![];
    let mut sink = |event| {
        if cancel_on_message && matches!(event, Event::Message { .. }) {
            tx.try_send(Control::Cancel).unwrap();
        }
        events.push(event);
        Ok(())
    };
    let mut served = 0;
    tokio::select! {
        result = providers.run(request,rx,Cancellation::default(),&mut sink) => result.unwrap(),
        _ = async {
            loop {
                let (mut socket,_)=listener.accept().await.unwrap();
                let (status,body)=replies.get(served).expect("unexpected request replay");
                served+=1;
                check_request(&mut socket,protocol,saved_ua.and_then(|p| p.1)).await;
                let response=format!("HTTP/1.1 {status} Mock\r\nContent-Type: text/event-stream\r\nRetry-After: 0\r\nConnection: close\r\n\r\n{body}");
                socket.write_all(response.as_bytes()).await.unwrap();
                // Keep the body open until cancellation, without a timing race.
                if cancel_on_message { std::future::pending::<()>().await; }
            }
        } => unreachable!(),
    }
    assert_eq!(served, replies.len());
    assert_eq!(reads.load(Ordering::Relaxed), before + 1);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                Event::Finished { .. } | Event::Cancelled | Event::Error { .. }
            ))
            .count(),
        1
    );
    let wire = serde_json::to_string(&events).unwrap();
    for withheld in [KEY, "private-header", "Москва", "city"] {
        assert!(!wire.contains(withheld));
    }
    events
}

fn message(events: &[Event]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Message { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn saved_profiles_discover_overrides_and_stream_all_three_api_protocols() {
    for (protocol, body) in [
        (OpenAiChatCompletions, CHAT),
        (OpenAiResponses, RESPONSES),
        (AnthropicMessages, MESSAGES),
    ] {
        let events = run(protocol, &[(200, body)], false).await;
        assert_eq!(message(&events), "Привет 🌍");
        for (call, tool) in [("call_a", "weather"), ("call_b", "clock")] {
            let phases: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Event::Tool { id, name, phase } if id == call && name == tool => Some(*phase),
                    _ => None,
                })
                .collect();
            assert_eq!(phases, [ToolPhase::Started, ToolPhase::Generated]);
        }
        assert!(events.iter().any(|e|matches!(e,Event::Usage { scope,input:Some(9),output:Some(7),cost_usd:None,.. } if *scope==UsageScope::Turn)));
        assert!(matches!(
            events.last(),
            Some(Event::Finished {
                reason: Some(FinishReason::ToolUse)
            })
        ));
    }
}

#[tokio::test]
async fn split_key_reflection_is_withheld_even_on_success_sse() {
    let reflected = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"safe fixture-87\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"24-only\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let events = run(OpenAiChatCompletions, &[(200, reflected)], false).await;
    assert_eq!(message(&events), "safe ");
    assert_eq!(
        events.last(),
        Some(&Event::Error {
            code: Failure::Provider
        })
    );
}

#[tokio::test]
async fn retries_rejections_once_but_never_replays_partial_output() {
    let events = run(OpenAiChatCompletions, &[(429, KEY), (200, CHAT)], false).await;
    assert!(matches!(
        &events[..],
        [
            Event::Status { .. },
            Event::Reconnect { attempt: 1 },
            ..,
            Event::Finished { .. }
        ]
    ));
    assert_eq!(message(&events), "Привет 🌍");
    let partial = run(OpenAiChatCompletions, &[(200, PARTIAL)], false).await;
    assert_eq!(message(&partial), "partial ");
    assert_eq!(
        partial.last(),
        Some(&Event::Error {
            code: Failure::Provider
        })
    );
    assert!(!partial.iter().any(|e| matches!(e, Event::Reconnect { .. })));
    let denied = run(OpenAiChatCompletions, &[(401, KEY)], false).await;
    assert_eq!(
        denied.last(),
        Some(&Event::Error {
            code: Failure::Authentication
        })
    );
}

#[tokio::test]
async fn cancellation_while_stream_is_open_is_terminal() {
    let events = run(OpenAiChatCompletions, &[(200, PARTIAL)], true).await;
    assert_eq!(message(&events), "partial ");
    assert_eq!(events.last(), Some(&Event::Cancelled));
}

#[tokio::test]
async fn retired_ua_is_never_sent_and_custom_ua_still_reaches_provider() {
    for old in [
        "codex_cli_rs (AccordCode)",
        "claude-cli (AccordCode)",
        "opencode (AccordCode)",
    ] {
        let events = run_with_saved_ua(
            OpenAiChatCompletions,
            &[(200, CHAT)],
            false,
            Some((old, None)),
        )
        .await;
        assert_eq!(message(&events), "Привет 🌍");
    }
    let events = run_with_saved_ua(
        OpenAiChatCompletions,
        &[(200, CHAT)],
        false,
        Some(("My-Actual-Custom/1", Some("my-actual-custom/1"))),
    )
    .await;
    assert_eq!(message(&events), "Привет 🌍");
}
