use std::{
    collections::{BTreeMap, HashMap},
    fs,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use accordcode_connections::FileConnectionStore;
use accordcode_domain::{
    AccordError, ApiProtocol, Cancellation, ClientProfile, ConnectionProfile, ConnectionStore,
    ContentBlock, ErrorKind, FinishReason, Message, MessageRole, ModelRef, ModelTransport,
    NormalizedRequest, RequestLimits, Result, SecretRef, SecretStore, SecretValue, StreamEvent,
    ToolDefinition, Usage,
};
use accordcode_gateway::HttpModelTransport;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Notify,
    task::JoinHandle,
};

const KEY: &[u8] = b"dummy-transport-key";
const ROTATED: &[u8] = b"dummy-rotated-key";
const CHAT: &str = include_str!("../../../tests/fixtures/protocols/openai_chat.sse");
const ANTHROPIC: &str = include_str!("../../../tests/fixtures/protocols/anthropic.sse");
const RESPONSES: &str = include_str!("../../../tests/fixtures/protocols/openai_responses.sse");
const TEXT: &str = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"first\"}}]}\n\n";

#[derive(Default)]
struct FakeSecrets {
    values: Mutex<HashMap<SecretRef, SecretValue>>,
    read_delay: Arc<AtomicU64>,
    read_started: Arc<AtomicBool>,
    read_finished: Arc<AtomicBool>,
}

impl SecretStore for FakeSecrets {
    fn read(&self, reference: &SecretRef) -> Result<Option<SecretValue>> {
        self.read_started.store(true, Ordering::Release);
        std::thread::sleep(Duration::from_millis(
            self.read_delay.load(Ordering::Relaxed),
        ));
        let result = self
            .values
            .lock()
            .unwrap()
            .get(reference)
            .map(|value| SecretValue::from_bytes(value.expose().to_vec()))
            .transpose();
        self.read_finished.store(true, Ordering::Release);
        result
    }

    fn write(&self, reference: &SecretRef, value: &SecretValue) -> Result<()> {
        self.values.lock().unwrap().insert(
            reference.clone(),
            SecretValue::from_bytes(value.expose().to_vec())?,
        );
        Ok(())
    }

    fn delete(&self, reference: &SecretRef) -> Result<()> {
        self.values.lock().unwrap().remove(reference);
        Ok(())
    }
}

struct Setup {
    directory: PathBuf,
    store: Arc<FileConnectionStore<FakeSecrets>>,
    profile: ConnectionProfile,
    transport: HttpModelTransport<FakeSecrets>,
    read_delay: Arc<AtomicU64>,
    read_started: Arc<AtomicBool>,
    read_finished: Arc<AtomicBool>,
}

impl Setup {
    fn new(url: String, protocol: ApiProtocol, client_profile: ClientProfile) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "accordcode-transport-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let secrets = FakeSecrets::default();
        let read_delay = secrets.read_delay.clone();
        let read_started = secrets.read_started.clone();
        let read_finished = secrets.read_finished.clone();
        let store =
            Arc::new(FileConnectionStore::open(directory.join("storage"), secrets).unwrap());
        let mut profile = store
            .create(
                "mock".to_owned(),
                url,
                protocol,
                vec!["dummy-model".to_owned()],
                &SecretValue::from_bytes(KEY.to_vec()).unwrap(),
            )
            .unwrap()
            .profile;
        profile.client_profile = client_profile;
        store.save(&profile, None).unwrap();
        let transport = HttpModelTransport::new(store.clone()).unwrap();
        Self {
            directory,
            store,
            profile,
            transport,
            read_delay,
            read_started,
            read_finished,
        }
    }

    fn request(&self) -> NormalizedRequest {
        NormalizedRequest {
            model: ModelRef {
                connection_id: self.profile.id.clone(),
                model_id: "dummy-model".to_owned(),
            },
            system: Some("dummy instructions".to_owned()),
            messages: vec![
                Message {
                    role: MessageRole::User,
                    content: vec![ContentBlock::Text {
                        text: "dummy prompt".to_owned(),
                    }],
                },
                Message {
                    role: MessageRole::Assistant,
                    content: vec![
                        ContentBlock::Text {
                            text: "checking".to_owned(),
                        },
                        ContentBlock::ToolUse {
                            id: "old_call".to_owned(),
                            name: "weather".to_owned(),
                            input: json!({"city": "Москва"}),
                        },
                    ],
                },
                Message {
                    role: MessageRole::User,
                    content: vec![ContentBlock::ToolResult {
                        tool_use_id: "old_call".to_owned(),
                        content: "dummy result".to_owned(),
                        is_error: false,
                    }],
                },
            ],
            tools: vec![ToolDefinition {
                name: "weather".to_owned(),
                description: "dummy tool".to_owned(),
                input_schema: json!({"type": "object", "properties": {"city": {"type": "string"}}}),
            }],
            limits: RequestLimits {
                max_output_tokens: 100,
                timeout_ms: 2000,
            },
            temperature: None,
            reasoning_effort: Default::default(),
        }
    }

    async fn run(
        &self,
        request: &NormalizedRequest,
        cancellation: Cancellation,
    ) -> (Vec<StreamEvent>, Result<()>) {
        let mut events = Vec::new();
        let result = tokio::time::timeout(
            Duration::from_secs(4),
            self.transport.stream(request, cancellation, &mut |event| {
                events.push(event);
                Ok(())
            }),
        )
        .await
        .unwrap();
        (events, result)
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

#[derive(Clone)]
struct Captured {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Value,
}

enum End {
    Complete,
    Disconnect,
    Hold,
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    end: End,
}

impl Reply {
    fn sse(body: &str) -> Self {
        Self {
            status: 200,
            headers: vec![(
                "Content-Type".to_owned(),
                "text/event-stream; charset=utf-8".to_owned(),
            )],
            body: body.as_bytes().to_vec(),
            end: End::Complete,
        }
    }

    fn status(status: u16) -> Self {
        Self {
            status,
            headers: vec![("Retry-After".to_owned(), "0".to_owned())],
            body: KEY.to_vec(),
            end: End::Complete,
        }
    }
}

struct MockServer {
    url: String,
    requests: Arc<Mutex<Vec<Captured>>>,
    received: Arc<Notify>,
    closed: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

async fn capture(socket: &mut TcpStream) -> Captured {
    let mut bytes = Vec::new();
    let header_end = loop {
        let mut buffer = [0; 1024];
        let size = socket.read(&mut buffer).await.unwrap();
        assert!(size > 0);
        bytes.extend_from_slice(&buffer[..size]);
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break end + 4;
        }
        assert!(bytes.len() < 64 * 1024);
    };
    let header = std::str::from_utf8(&bytes[..header_end]).unwrap();
    let path = header
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    let headers: BTreeMap<_, _> = header
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .map(|s| s.parse().unwrap())
        .unwrap_or(0);
    while bytes.len() < header_end + length {
        let mut buffer = [0; 1024];
        let size = socket.read(&mut buffer).await.unwrap();
        assert!(size > 0);
        bytes.extend_from_slice(&buffer[..size]);
    }
    let method = std::str::from_utf8(&bytes[..header_end])
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    Captured {
        method,
        path,
        headers,
        body: if length == 0 {
            Value::Null
        } else {
            serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap()
        },
    }
}

impl MockServer {
    async fn new(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::new(Notify::new());
        let captured = requests.clone();
        let signal = received.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let peer_closed = closed.clone();
        let task = tokio::spawn(async move {
            let mut replies = replies.into_iter();
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = capture(&mut socket).await;
                captured.lock().unwrap().push(request);
                signal.notify_one();
                let reply = replies.next().unwrap_or_else(|| Reply::status(500));
                let mut header = format!(
                    "HTTP/1.1 {} Mock\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n",
                    reply.status
                );
                for (name, value) in reply.headers {
                    header.push_str(&format!("{name}: {value}\r\n"));
                }
                header.push_str("\r\n");
                if socket.write_all(header.as_bytes()).await.is_err() {
                    continue;
                }
                for chunk in reply.body.chunks(7) {
                    let mut encoded = format!("{:x}\r\n", chunk.len()).into_bytes();
                    encoded.extend_from_slice(chunk);
                    encoded.extend_from_slice(b"\r\n");
                    if socket.write_all(&encoded).await.is_err() {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                match reply.end {
                    End::Complete => {
                        let _ = socket.write_all(b"0\r\n\r\n").await;
                    }
                    End::Disconnect => {}
                    End::Hold => {
                        let mut buffer = [0; 1];
                        let _ = socket.read(&mut buffer).await;
                        peer_closed.store(true, Ordering::Release);
                    }
                }
            }
        });
        Self {
            url,
            requests,
            received,
            closed,
            task,
        }
    }

    async fn wait_for_request(&self) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while self.requests.lock().unwrap().is_empty() {
                self.received.notified().await;
            }
        })
        .await
        .unwrap();
    }

    fn requests(&self) -> Vec<Captured> {
        self.requests.lock().unwrap().clone()
    }

    async fn wait_for_close(&self) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !self.closed.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn assert_terminal(events: &[StreamEvent], result: &Result<()>) {
    let terminals: Vec<_> = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                StreamEvent::Finished(_) | StreamEvent::Error(_) | StreamEvent::Cancelled
            )
        })
        .collect();
    assert_eq!(terminals.len(), 1);
    match result {
        Ok(()) => assert!(matches!(terminals[0], StreamEvent::Finished(_))),
        Err(error) if error.kind == ErrorKind::Cancelled => {
            assert_eq!(terminals[0], &StreamEvent::Cancelled)
        }
        Err(error) => assert_eq!(terminals[0], &StreamEvent::Error(error.clone())),
    }
    for event in events {
        if let StreamEvent::Error(error) = event {
            assert!(!error.message.contains(std::str::from_utf8(KEY).unwrap()));
        }
    }
}

#[tokio::test]
async fn three_wire_protocols_encode_history_headers_and_verified_profiles_without_emulation() {
    for (protocol, fixture, endpoint) in [
        (ApiProtocol::AnthropicMessages, ANTHROPIC, "/v1/messages"),
        (
            ApiProtocol::OpenAiChatCompletions,
            CHAT,
            "/v1/chat/completions",
        ),
        (ApiProtocol::OpenAiResponses, RESPONSES, "/v1/responses"),
    ] {
        let verified: &[ClientProfile] = &[
            ClientProfile::ClaudeCode,
            ClientProfile::Codex,
            ClientProfile::OpenCode,
        ];
        let replies = (0..verified.len() + 2)
            .map(|_| Reply::sse(fixture))
            .collect();
        let server = MockServer::new(replies).await;
        let mut setup = Setup::new(server.url.clone(), protocol, ClientProfile::Default);
        let request = setup.request();
        let (events, result) = setup.run(&request, Cancellation::default()).await;
        assert_terminal(&events, &result);
        result.unwrap();
        let (cached_input_tokens, cache_write_tokens) =
            if protocol == ApiProtocol::AnthropicMessages {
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
        let first = server.requests().remove(0);
        assert_eq!(first.path, endpoint);
        assert_eq!(first.headers["accept"], "text/event-stream");
        assert_eq!(first.body["model"], "dummy-model");
        assert_eq!(first.body["stream"], true);
        assert_eq!(
            first.headers["user-agent"],
            format!("AccordCode/{}", env!("CARGO_PKG_VERSION"))
        );
        match protocol {
            ApiProtocol::AnthropicMessages => {
                assert_eq!(first.headers["x-api-key"].as_bytes(), KEY);
                assert_eq!(first.headers["anthropic-version"], "2023-06-01");
                assert!(!first.headers.contains_key("authorization"));
                assert_eq!(first.body["system"], "dummy instructions");
                assert_eq!(first.body["max_tokens"], 100);
                assert_eq!(
                    first.body["messages"][1]["content"][1]["input"],
                    json!({"city": "Москва"})
                );
                assert_eq!(
                    first.body["messages"][2]["content"][0]["tool_use_id"],
                    "old_call"
                );
                assert_eq!(
                    first.body["tools"][0]["input_schema"],
                    request.tools[0].input_schema
                );
            }
            ApiProtocol::OpenAiChatCompletions => {
                assert_eq!(first.headers["authorization"], "Bearer dummy-transport-key");
                assert_eq!(first.body["max_completion_tokens"], 100);
                assert_eq!(first.body["messages"][0]["content"], "dummy instructions");
                assert_eq!(first.body["messages"][2]["tool_calls"][0]["id"], "old_call");
                assert_eq!(first.body["messages"][3]["role"], "tool");
                assert_eq!(first.body["messages"][3]["content"], "dummy result");
                assert_eq!(first.body["stream_options"]["include_usage"], true);
                assert_eq!(
                    first.body["tools"][0]["function"]["parameters"],
                    request.tools[0].input_schema
                );
            }
            ApiProtocol::OpenAiResponses => {
                assert_eq!(first.headers["authorization"], "Bearer dummy-transport-key");
                assert_eq!(first.body["instructions"], "dummy instructions");
                assert_eq!(first.body["max_output_tokens"], 100);
                assert_eq!(first.body["store"], false);
                assert_eq!(first.body["input"][2]["type"], "function_call");
                assert_eq!(first.body["input"][3]["type"], "function_call_output");
                assert_eq!(first.body["input"][3]["output"], "dummy result");
                assert_eq!(
                    first.body["tools"][0]["parameters"],
                    request.tools[0].input_schema
                );
            }
        }
        for profile in verified {
            setup.profile.client_profile = *profile;
            setup.store.save(&setup.profile, None).unwrap();
            let (events, result) = setup.run(&request, Cancellation::default()).await;
            assert_terminal(&events, &result);
            result.unwrap();
            let captured = server.requests().last().cloned().unwrap();
            assert_eq!(captured.path, first.path);
            assert_eq!(captured.body, first.body);
            assert_eq!(captured.headers, first.headers);
            assert!(captured.headers["user-agent"].starts_with("AccordCode/"));
            assert!(!captured.headers.contains_key("x-app"));
            assert!(!captured.headers.contains_key("originator"));
        }

        let other = Setup::new(server.url.clone(), protocol, ClientProfile::Default);
        let (events, result) = other.run(&other.request(), Cancellation::default()).await;
        assert_terminal(&events, &result);
        result.unwrap();
        let requests = server.requests();
        let second = requests.last().unwrap();
        assert_eq!(&first.path, &second.path);
        assert_eq!(&first.body, &second.body);
        assert_eq!(&first.headers, &second.headers);
        setup.store.delete(&setup.profile.id).unwrap();
    }
}

#[tokio::test]
async fn http_errors_are_redacted_and_retry_is_bounded_before_output() {
    for status in [400, 401, 403, 404, 429, 500, 503] {
        let server = MockServer::new(vec![Reply::status(status), Reply::sse(CHAT)]).await;
        let setup = Setup::new(
            format!("{}/custom/v1/", server.url),
            ApiProtocol::OpenAiChatCompletions,
            ClientProfile::Default,
        );
        let (events, result) = setup.run(&setup.request(), Cancellation::default()).await;
        assert_terminal(&events, &result);
        if status < 429 {
            let error = result.unwrap_err().message;
            assert!(error.contains(&status.to_string()));
            if status == 401 {
                assert!(error.contains("API key rejected"));
            }
            if status == 404 {
                assert!(error.contains("check base URL"));
            }
            assert_eq!(server.requests().len(), 1);
            assert_eq!(events.len(), 1);
        } else {
            result.unwrap();
            assert_eq!(server.requests().len(), 2);
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, StreamEvent::ToolStart { .. }))
                    .count(),
                2
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, StreamEvent::TextDelta { .. }))
                    .count(),
                1
            );
        }
        assert!(
            server
                .requests()
                .iter()
                .all(|request| request.path == "/custom/v1/chat/completions")
        );
        setup.store.delete(&setup.profile.id).unwrap();
    }
    let server = MockServer::new(vec![
        Reply::status(429),
        Reply::status(503),
        Reply::sse(CHAT),
    ])
    .await;
    let setup = Setup::new(
        server.url.clone(),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let (events, result) = setup.run(&setup.request(), Cancellation::default()).await;
    assert_terminal(&events, &result);
    assert!(result.unwrap_err().message.contains("503"));
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn partial_output_errors_eof_and_disconnect_never_replay() {
    for (body, end) in [
        (TEXT.to_owned(), End::Complete),
        (TEXT.to_owned(), End::Disconnect),
        (
            format!("{TEXT}data: {{\"error\":{{\"message\":\"dummy-transport-key\"}}}}\n\n"),
            End::Complete,
        ),
        (format!("{TEXT}data: {{"), End::Complete),
    ] {
        let mut reply = Reply::sse(&body);
        reply.end = end;
        let server = MockServer::new(vec![reply, Reply::sse(CHAT)]).await;
        let setup = Setup::new(
            server.url.clone(),
            ApiProtocol::OpenAiChatCompletions,
            ClientProfile::Default,
        );
        let (events, result) = setup.run(&setup.request(), Cancellation::default()).await;
        assert_terminal(&events, &result);
        assert_eq!(result.unwrap_err().kind, ErrorKind::Transport);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0],
            StreamEvent::TextDelta {
                block_index: 0,
                text: "first".to_owned()
            }
        );
        assert_eq!(server.requests().len(), 1);
        setup.store.delete(&setup.profile.id).unwrap();
    }
}

#[tokio::test]
async fn redirects_never_send_credentials_to_another_origin() {
    let target = MockServer::new(vec![Reply::sse(CHAT)]).await;
    let mut redirect = Reply::status(307);
    redirect
        .headers
        .push(("Location".to_owned(), format!("{}/stolen", target.url)));
    let origin = MockServer::new(vec![redirect]).await;
    let setup = Setup::new(
        origin.url.clone(),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let (events, result) = setup.run(&setup.request(), Cancellation::default()).await;
    assert_terminal(&events, &result);
    assert!(result.unwrap_err().message.contains("307"));
    assert_eq!(origin.requests().len(), 1);
    assert!(target.requests().is_empty());
}

// Real loopback provider, with headers delivered before the old cutoff and
// the first actual SSE event arriving after it. Kept opt-in to avoid making
// every ordinary gateway test run wait over half a minute.
#[tokio::test]
#[ignore = "real 31-second first-token regression; run explicitly"]
async fn compatible_provider_first_token_after_old_thirty_second_limit_succeeds() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let setup = Setup::new(
        format!("http://{}", listener.local_addr().unwrap()),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let provider = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = capture(&mut socket).await;
        assert_eq!(request.path, "/v1/chat/completions");
        assert_eq!(request.body["stream"], true);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            CHAT.len()
        );
        socket.write_all(header.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(31)).await;
        socket.write_all(CHAT.as_bytes()).await.unwrap();
    });
    let mut request = setup.request();
    request.limits.timeout_ms = 90_000;
    let mut events = Vec::new();
    let result = tokio::time::timeout(
        Duration::from_secs(70),
        setup
            .transport
            .stream(&request, Cancellation::default(), &mut |event| {
                events.push(event);
                Ok(())
            }),
    )
    .await
    .expect("first-token regression exceeded its outer test deadline");
    assert_terminal(&events, &result);
    result.expect("compatible provider's first token after 31 seconds must succeed");
    provider.await.unwrap();
}

#[tokio::test]
async fn timeout_and_cancel_stop_io_release_lease_and_have_one_terminal() {
    for cancel in [false, true] {
        let mut reply = Reply::sse("");
        reply.end = End::Hold;
        let server = MockServer::new(vec![reply]).await;
        let setup = Setup::new(
            server.url.clone(),
            ApiProtocol::OpenAiChatCompletions,
            ClientProfile::Default,
        );
        let mut request = setup.request();
        request.limits.timeout_ms = if cancel { 2000 } else { 100 };
        let cancellation = Cancellation::default();
        let (outcome, ()) = tokio::join!(setup.run(&request, cancellation.clone()), async {
            server.wait_for_request().await;
            assert!(setup.store.delete(&setup.profile.id).is_err());
            if cancel {
                cancellation.cancel();
            }
        });
        let (events, result) = outcome;
        assert_terminal(&events, &result);
        let error = result.unwrap_err();
        if cancel {
            assert_eq!(error.kind, ErrorKind::Cancelled);
        } else {
            assert!(error.message.contains("timed out"));
        }
        assert_eq!(server.requests().len(), 1);
        server.wait_for_close().await;
        setup.store.delete(&setup.profile.id).unwrap();
    }
}

#[tokio::test]
async fn rotation_keeps_request_snapshot_through_retry_then_uses_new_key() {
    let mut unavailable = Reply::status(503);
    unavailable.headers.clear();
    let server = MockServer::new(vec![unavailable, Reply::sse(CHAT), Reply::sse(CHAT)]).await;
    let setup = Setup::new(
        server.url.clone(),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let request = setup.request();
    let (outcome, ()) = tokio::join!(setup.run(&request, Cancellation::default()), async {
        server.wait_for_request().await;
        assert!(setup.store.delete(&setup.profile.id).is_err());
        setup
            .store
            .save(
                &setup.profile,
                Some(&SecretValue::from_bytes(ROTATED.to_vec()).unwrap()),
            )
            .unwrap();
    });
    assert_terminal(&outcome.0, &outcome.1);
    outcome.1.unwrap();
    setup
        .run(&request, Cancellation::default())
        .await
        .1
        .unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[0].headers["authorization"],
        "Bearer dummy-transport-key"
    );
    assert_eq!(
        requests[1].headers["authorization"],
        "Bearer dummy-transport-key"
    );
    assert_eq!(
        requests[2].headers["authorization"],
        "Bearer dummy-rotated-key"
    );
    setup.store.delete(&setup.profile.id).unwrap();
}

#[tokio::test]
async fn preflight_cancel_sink_failure_and_cancel_after_text_do_not_replay() {
    let server = MockServer::new(vec![Reply::sse(CHAT), Reply::sse(CHAT)]).await;
    let setup = Setup::new(
        server.url.clone(),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let request = setup.request();
    let cancellation = Cancellation::default();
    cancellation.cancel();
    let (events, result) = setup.run(&request, cancellation).await;
    assert_terminal(&events, &result);
    assert_eq!(events, vec![StreamEvent::Cancelled]);
    assert!(server.requests().is_empty());
    let mut events = Vec::new();
    let error = AccordError::invalid("dummy sink failed");
    let result = setup
        .transport
        .stream(&request, Cancellation::default(), &mut |event| {
            events.push(event);
            Err(error.clone())
        })
        .await;
    assert_eq!(result, Err(error));
    assert_eq!(events.len(), 1);
    let cancellation = Cancellation::default();
    let mut events = Vec::new();
    let result = setup
        .transport
        .stream(&request, cancellation.clone(), &mut |event| {
            if matches!(event, StreamEvent::TextDelta { .. }) {
                cancellation.cancel();
            }
            events.push(event);
            Ok(())
        })
        .await;
    assert_terminal(&events, &result);
    assert_eq!(events.len(), 2);
    assert_eq!(server.requests().len(), 2);
    setup.store.delete(&setup.profile.id).unwrap();
}

#[tokio::test]
async fn invalid_requests_and_content_type_fail_explicitly() {
    let mut reply = Reply::sse(CHAT);
    reply.headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
    let server = MockServer::new(vec![reply]).await;
    let setup = Setup::new(
        server.url.clone(),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let mut invalid = setup.request();
    invalid.tools[0].input_schema = json!(false);
    let (events, result) = setup.run(&invalid, Cancellation::default()).await;
    assert_terminal(&events, &result);
    assert_eq!(result.unwrap_err().kind, ErrorKind::InvalidInput);
    assert!(server.requests().is_empty());
    let (events, result) = setup.run(&setup.request(), Cancellation::default()).await;
    assert_terminal(&events, &result);
    assert_eq!(result.unwrap_err().kind, ErrorKind::Transport);
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn blocking_secret_read_does_not_block_request_timeout_or_cancellation() {
    for cancel in [false, true] {
        let server = MockServer::new(vec![]).await;
        let setup = Setup::new(
            server.url.clone(),
            ApiProtocol::OpenAiChatCompletions,
            ClientProfile::Default,
        );
        setup.read_delay.store(500, Ordering::Relaxed);
        setup.read_started.store(false, Ordering::Release);
        setup.read_finished.store(false, Ordering::Release);
        let mut request = setup.request();
        request.limits.timeout_ms = if cancel { 2000 } else { 40 };
        let cancellation = Cancellation::default();
        let started = std::time::Instant::now();
        let (outcome, ()) = tokio::join!(setup.run(&request, cancellation.clone()), async {
            if cancel {
                while !setup.read_started.load(Ordering::Acquire) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                cancellation.cancel();
            }
        });
        assert!(started.elapsed() < Duration::from_millis(350));
        assert_terminal(&outcome.0, &outcome.1);
        assert_eq!(
            outcome.1.unwrap_err().kind,
            if cancel {
                ErrorKind::Cancelled
            } else {
                ErrorKind::Transport
            }
        );
        assert!(server.requests().is_empty());
        tokio::time::timeout(Duration::from_secs(2), async {
            while !setup.read_finished.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        // The fake backend sets read_finished immediately before returning.
        // The detached worker still has to drop its acquired lease; avoid
        // assuming that another thread has already run that destructor.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match setup.store.delete(&setup.profile.id) {
                    Ok(()) => break,
                    Err(error)
                        if error.kind == ErrorKind::InvalidInput
                            && error.message.contains("release all task leases") =>
                    {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Err(error) => panic!("Unexpected delete error: {error}"),
                }
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn delayed_discovery_cannot_replace_new_limits_or_rotated_credentials() {
    use accordcode_domain::{ModelCache, ModelInfo, ModelMetadata};
    for rotate in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let setup = Setup::new(
            format!("http://{}/v1", listener.local_addr().unwrap()),
            ApiProtocol::OpenAiChatCompletions,
            ClientProfile::Default,
        );
        let id = &setup.profile.id;
        let cache = ModelCache {
            fetched_at: 1,
            models: vec![ModelInfo {
                id: "model".into(),
                display_name: None,
                context_window: None,
                price_in: None,
                price_out: None,
                free: false,
            }],
        };
        let catalog = |limit| {
            BTreeMap::from([(
                "model".into(),
                ModelMetadata {
                    max_output: Some(limit),
                    ..Default::default()
                },
            )])
        };
        setup
            .store
            .save_catalog(&setup.profile, cache.clone(), catalog(128))
            .unwrap();
        let current = setup.store.get(id).unwrap().unwrap();
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = vec![];
            while !bytes.ends_with(b"\r\n\r\n") {
                bytes.push(socket.read_u8().await.unwrap());
            }
            assert!(
                String::from_utf8(bytes)
                    .unwrap()
                    .contains("authorization: Bearer dummy-transport-key")
            );
            if rotate {
                setup
                    .store
                    .save(
                        &current,
                        Some(&SecretValue::from_bytes(ROTATED.to_vec()).unwrap()),
                    )
                    .unwrap();
            } else {
                // Same second, identical basic cache; only the extended limit changes.
                setup
                    .store
                    .save_catalog(&current, cache, catalog(512))
                    .unwrap();
            }
            socket.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"data\":[{\"id\":\"model\",\"max_output_tokens\":256}]}").await.unwrap();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                accordcode_gateway::refresh_catalog(setup.store.clone(), id),
                server
            )
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap_err().kind, ErrorKind::Storage);
        if rotate {
            assert!(setup.store.effective_catalog(id).unwrap().is_empty());
            assert_eq!(setup.store.acquire(id).unwrap().secret().expose(), ROTATED);
        } else {
            assert_eq!(setup.store.effective_catalog(id).unwrap(), catalog(512));
        }
    }
}

#[tokio::test]
async fn refresh_catalog_updates_metadata_without_replacing_manual_models() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let setup = Setup::new(
        format!("http://{}/v1", listener.local_addr().unwrap()),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = vec![];
        while !bytes.ends_with(b"\r\n\r\n") {
            bytes.push(socket.read_u8().await.unwrap());
        }
        assert!(bytes.starts_with(b"GET /v1/models HTTP/1.1"));
        socket.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"data\":[{\"id\":\"new-model\",\"max_output_tokens\":512}]}").await.unwrap();
    });
    let id = &setup.profile.id;
    let fetch = accordcode_gateway::refresh_catalog(setup.store.clone(), id)
        .await
        .unwrap();
    server.await.unwrap();
    let updated = setup.store.get(id).unwrap().unwrap();
    assert_eq!(updated.model_ids, setup.profile.model_ids);
    assert_eq!(updated.model_cache.unwrap().models, fetch.models);
    assert_eq!(
        setup.store.effective_catalog(id).unwrap()["new-model"].max_output,
        Some(512)
    );
}

#[test]
fn catalog_commit_rejects_profile_model_selection_changed_during_fetch() {
    let setup = Setup::new(
        "http://127.0.0.1:1/v1".into(),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let original = setup.store.get(&setup.profile.id).unwrap().unwrap();
    let mut changed = original.clone();
    changed.model_ids = vec!["user-selected-model".into()];
    setup.store.save(&changed, None).unwrap();
    let cache = accordcode_domain::ModelCache {
        models: vec![accordcode_domain::ModelInfo {
            id: "provider-model".into(),
            display_name: None,
            context_window: None,
            price_in: None,
            price_out: None,
            free: false,
        }],
        fetched_at: 10,
    };
    let catalog = std::collections::BTreeMap::from([(
        "provider-model".into(),
        accordcode_domain::ModelMetadata::default(),
    )]);
    assert!(setup.store.save_catalog(&original, cache, catalog).is_err());
    assert_eq!(
        setup
            .store
            .get(&setup.profile.id)
            .unwrap()
            .unwrap()
            .model_ids,
        vec!["user-selected-model"]
    );
}

#[tokio::test]
async fn router_relogin_requires_current_official_profile_and_preserves_selection() {
    use accordcode_gateway::OpenRouterOAuth;
    let setup = Setup::new(
        "http://127.0.0.1:1".into(),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let new_key = || SecretValue::from_bytes(ROTATED.to_vec()).unwrap();
    let relogin = |profile| OpenRouterOAuth::relogin(setup.store.clone(), profile, new_key());
    assert!(relogin(setup.profile.clone()).await.is_err());
    let profile = OpenRouterOAuth::create_connection(
        setup.store.clone(),
        "router".into(),
        vec!["mock/model".into()],
        SecretValue::from_bytes(KEY.to_vec()).unwrap(),
    )
    .await
    .unwrap()
    .profile;
    setup.store.select_connection(&profile.id).unwrap();
    let mut edited = profile.clone();
    edited.name = "renamed".into();
    setup.store.save(&edited, None).unwrap();
    assert!(relogin(profile.clone()).await.is_err());
    assert_eq!(
        setup.store.acquire(&profile.id).unwrap().secret().expose(),
        KEY
    );
    let current = relogin(edited.clone()).await.unwrap().profile;
    assert_eq!(current.id, profile.id);
    assert_eq!(current.name, edited.name);
    assert_eq!(
        setup.store.acquire(&profile.id).unwrap().secret().expose(),
        ROTATED
    );
    assert!(setup.store.sign_out(&edited).is_err());
    setup.store.sign_out(&current).unwrap();
    assert!(setup.store.acquire(&profile.id).is_err());
    let signed_out = setup.store.get(&profile.id).unwrap().unwrap();
    assert_eq!(signed_out.model_ids, profile.model_ids);
    assert_eq!(
        setup.store.selected_connection().unwrap(),
        Some(profile.id.clone())
    );
    relogin(signed_out).await.unwrap();
    assert_eq!(
        setup.store.acquire(&profile.id).unwrap().secret().expose(),
        ROTATED
    );
    setup.store.delete(&profile.id).unwrap();
    assert!(relogin(current).await.is_err());
    assert!(setup.store.get(&profile.id).unwrap().is_none());
}

#[tokio::test]
async fn openrouter_connection_stores_key_only_in_vault_and_pins_api_base() {
    let setup = Setup::new(
        "http://127.0.0.1:1".into(),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let saved = accordcode_gateway::OpenRouterOAuth::create_connection(
        setup.store.clone(),
        "router".into(),
        vec!["mock/model".into()],
        SecretValue::from_bytes(ROTATED.to_vec()).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(saved.profile.base_url, "https://openrouter.ai/api/v1");
    assert_eq!(saved.profile.protocol, ApiProtocol::OpenAiChatCompletions);
    assert_eq!(
        setup
            .store
            .acquire(&saved.profile.id)
            .unwrap()
            .secret()
            .expose(),
        ROTATED
    );
    assert_eq!(
        setup
            .store
            .acquire(&setup.profile.id)
            .unwrap()
            .secret()
            .expose(),
        KEY
    );
    assert!(
        !fs::read_to_string(setup.directory.join("storage/connections.json"))
            .unwrap()
            .contains("dummy-rotated-key")
    );
}

#[tokio::test]
async fn model_overrides_limit_generation_and_reject_unsupported_inputs_before_http() {
    use accordcode_domain::ModelMetadata;
    let server = MockServer::new(vec![Reply::sse(CHAT)]).await;
    let setup = Setup::new(
        server.url.clone(),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let request = setup.request();
    let set = |settings| {
        setup
            .store
            .set_model_override(&setup.profile.id, "dummy-model", Some(settings))
            .unwrap()
    };
    set(ModelMetadata {
        tools: Some(false),
        ..Default::default()
    });
    assert_eq!(
        setup
            .run(&request, Cancellation::default())
            .await
            .1
            .unwrap_err()
            .kind,
        ErrorKind::Unsupported
    );
    set(ModelMetadata {
        vision: Some(false),
        max_output: Some(42),
        ..Default::default()
    });
    let mut image = request.clone();
    image.messages[0].content.push(ContentBlock::Image {
        media_type: "image/png".into(),
        data: "YWJj".into(),
    });
    assert_eq!(
        setup
            .run(&image, Cancellation::default())
            .await
            .1
            .unwrap_err()
            .kind,
        ErrorKind::Unsupported
    );
    assert!(server.requests().is_empty());
    setup
        .run(&request, Cancellation::default())
        .await
        .1
        .unwrap();
    assert_eq!(server.requests()[0].body["max_completion_tokens"], 42);
    assert_eq!(request.limits.max_output_tokens, 100);
}

#[tokio::test]
async fn interrupted_tool_only_output_is_never_replayed() {
    // A tool call is observable output even when no text has arrived yet.
    let body = CHAT
        .split("\n\n")
        .skip(1)
        .take(4)
        .collect::<Vec<_>>()
        .join("\n\n")
        + "\n\n";
    for end in [End::Complete, End::Disconnect] {
        let mut reply = Reply::sse(&body);
        reply.end = end;
        let server = MockServer::new(vec![reply, Reply::sse(CHAT)]).await;
        let setup = Setup::new(
            server.url.clone(),
            ApiProtocol::OpenAiChatCompletions,
            ClientProfile::Default,
        );
        let (events, result) = setup.run(&setup.request(), Cancellation::default()).await;
        assert_terminal(&events, &result);
        assert_eq!(result.unwrap_err().kind, ErrorKind::Transport);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::ToolStart { .. }))
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, StreamEvent::TextDelta { .. }))
        );
        assert_eq!(server.requests().len(), 1);
        setup.store.delete(&setup.profile.id).unwrap();
    }
}

#[test]
fn changing_provider_with_high_reasoning_falls_back_to_auto() {
    use accordcode_domain::{ClientAdapter, ReasoningEffort};
    use accordcode_gateway::{ClientAdapters, effective_reasoning_effort};
    let fixture = Setup::new(
        "https://api.openai.com/v1".to_owned(),
        ApiProtocol::OpenAiResponses,
        ClientProfile::default(),
    );
    let mut profile = fixture.profile.clone();
    profile.model_ids = vec!["o3".to_owned()];
    let mut request = fixture.request();
    request.model.model_id = "o3".to_owned();
    request.reasoning_effort = ReasoningEffort::High;
    assert_eq!(
        effective_reasoning_effort(&profile, "o3", ReasoningEffort::High),
        ReasoningEffort::High
    );
    assert_eq!(
        ClientAdapters.adapt(&profile, &request).unwrap().body["reasoning"]["effort"],
        "high"
    );
    profile.base_url = "https://third-party.example/v1".to_owned();
    assert_eq!(
        effective_reasoning_effort(&profile, "o3", ReasoningEffort::High),
        ReasoningEffort::Auto
    );
    assert!(
        ClientAdapters
            .adapt(&profile, &request)
            .unwrap()
            .body
            .get("reasoning")
            .is_none()
    );
}

#[test]
fn actual_plan_reasoning_effort_uses_documented_responses_controls() {
    use accordcode_domain::{Auth, ClientAdapter, ReasoningEffort};
    use accordcode_gateway::{ClientAdapters, reasoning_efforts};
    let fixture = Setup::new(
        "https://api.openai.com/v1".to_owned(),
        ApiProtocol::OpenAiResponses,
        ClientProfile::Default,
    );
    let mut profile = fixture.profile.clone();
    profile.auth = Auth::ChatGptPlan("plan-ref".to_owned().try_into().unwrap());
    profile.model_ids = vec!["gpt-6.2-sol".into()];
    let mut request = fixture.request();
    request.model.model_id = "gpt-6.2-sol".into();
    for (effort, wire) in [
        (ReasoningEffort::Low, "low"),
        (ReasoningEffort::Medium, "medium"),
        (ReasoningEffort::High, "high"),
        (ReasoningEffort::Xhigh, "xhigh"),
        (ReasoningEffort::Max, "max"),
    ] {
        assert!(reasoning_efforts(&profile, &request.model.model_id).contains(&effort));
        request.reasoning_effort = effort;
        let body = ClientAdapters.adapt(&profile, &request).unwrap().body;
        assert_eq!(body["reasoning"]["effort"], wire);
        assert!(body.get("temperature").is_none());
    }
    request.reasoning_effort = ReasoningEffort::Auto;
    assert!(
        ClientAdapters
            .adapt(&profile, &request)
            .unwrap()
            .body
            .get("reasoning")
            .is_none()
    );
    profile.auth = fixture.profile.auth.clone();
    profile.base_url = "https://third-party.example/v1".into();
    assert_eq!(
        reasoning_efforts(&profile, &request.model.model_id),
        &[ReasoningEffort::Auto]
    );
}

#[tokio::test]
async fn fallback_only_after_transient_http_rejection() {
    for status in [400, 401, 429, 503] {
        let server = MockServer::new(vec![Reply::status(status), Reply::status(status)]).await;
        let setup = Setup::new(
            server.url.clone(),
            ApiProtocol::OpenAiChatCompletions,
            ClientProfile::Default,
        );
        let (result, rejected) = setup
            .transport
            .stream_attempt(&setup.request(), &Cancellation::default(), &mut |_| {
                panic!("unexpected stream event")
            })
            .await;
        assert!(result.is_err());
        assert_eq!(rejected, matches!(status, 429 | 503));
    }
}

#[tokio::test]
async fn pasted_chat_endpoint_and_model_check_use_exact_routes() {
    let listing = Reply {
        status: 200,
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: br#"{"data":[{"id":"dummy-model"},{"id":"deepseek-flash"}]}"#.to_vec(),
        end: End::Complete,
    };
    // Some compatible servers serialize absent fields as null on continuation chunks.
    let chat = CHAT.replace(
        r#""index":0,"function":{"arguments":"сква"#,
        r#""index":0,"id":null,"type":null,"function":{"name":null,"arguments":"сква"#,
    );
    assert_ne!(chat, CHAT);
    let server = MockServer::new(vec![listing, Reply::sse(&chat)]).await;
    let setup = Setup::new(
        format!("{}/v1/chat/completions", server.url),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let lease = setup.store.acquire(&setup.profile.id).unwrap();
    let models = accordcode_gateway::check_connection_detailed(&lease)
        .await
        .unwrap();
    assert!(models.models.iter().any(|m| m.id == "deepseek-flash"));
    drop(lease);
    let (events, result) = setup.run(&setup.request(), Cancellation::default()).await;
    assert_terminal(&events, &result);
    result.unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/v1/models");
    assert!(requests[0].body.is_null());
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].path, "/v1/chat/completions");
    assert_eq!(requests[1].body["model"], "dummy-model");

    let wrong = Setup::new(
        format!("{}/v1/chat/completions", server.url),
        ApiProtocol::OpenAiResponses,
        ClientProfile::Default,
    );
    let (_, err) = wrong.run(&wrong.request(), Cancellation::default()).await;
    assert!(err.unwrap_err().message.contains("selected API protocol"));
    let lease = wrong.store.acquire(&wrong.profile.id).unwrap();
    assert!(
        accordcode_gateway::check_connection_detailed(&lease)
            .await
            .unwrap_err()
            .message
            .contains("selected API protocol")
    );
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn official_deepseek_chat_supports_tool_followups_without_breaking_other_providers() {
    use accordcode_domain::ClientAdapter;
    use accordcode_gateway::ClientAdapters;
    let fixture = Setup::new(
        "https://api.deepseek.com".into(),
        ApiProtocol::OpenAiChatCompletions,
        ClientProfile::Default,
    );
    let mut profile = fixture.profile.clone();
    profile.model_ids = vec!["deepseek-flash".into()];
    let mut first = fixture.request();
    first.model.model_id = "deepseek-flash".into();
    // The fixture history normally contains assistant/tool turns; test both
    // initial user-only request with tools and a subsequent tool response.
    let followup = first.clone();
    first.messages.truncate(1);
    for req in [&first, &followup] {
        let body = ClientAdapters.adapt(&profile, req).unwrap().body;
        assert_eq!(body["model"], "deepseek-flash");
        assert_eq!(body["max_tokens"], 100);
        assert!(body.get("max_completion_tokens").is_none());
        assert!(body.get("n").is_none());
        assert_eq!(body["thinking"]["type"], "disabled");
        assert!(body["tools"].is_array());
        assert!(body.get("reasoning_effort").is_none());
    }
    let mut text = first.clone();
    text.tools.clear();
    let body = ClientAdapters.adapt(&profile, &text).unwrap().body;
    assert_eq!(body["max_tokens"], 100);
    assert!(
        body.get("thinking").is_none(),
        "text-only keeps provider default thinking"
    );
    let mut history_only = followup.clone();
    history_only.tools.clear();
    assert_eq!(
        ClientAdapters.adapt(&profile, &history_only).unwrap().body["thinking"]["type"],
        "disabled"
    );
    // A different origin, even using a DeepSeek model ID, retains its own
    // OpenAI-compatible contract.
    profile.base_url = "https://proxy.example.invalid/v1".into();
    let body = ClientAdapters.adapt(&profile, &first).unwrap().body;
    assert_eq!(body["max_completion_tokens"], 100);
    assert!(body.get("max_tokens").is_none() && body.get("thinking").is_none());
    profile.base_url = "https://api.deepseek.com.evil.invalid/v1".into();
    assert!(
        ClientAdapters
            .adapt(&profile, &first)
            .unwrap()
            .body
            .get("thinking")
            .is_none()
    );
}
