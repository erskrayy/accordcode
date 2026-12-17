use std::{
    collections::HashMap,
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
    ApiProtocol, ClientProfile, ConnectionId, ConnectionProfile, ConnectionStore, ErrorKind,
    Result, SecretRef, SecretStore, SecretValue,
};
use accordcode_gateway::LocalGateway;
use reqwest::{Client, header::HeaderValue};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

const NATIVE: &[u8] = include_bytes!("../../../tests/fixtures/native-message.json");
const SSE: &[u8] = include_bytes!("../../../tests/fixtures/protocols/anthropic.sse");

#[derive(Default)]
struct FakeSecrets(Mutex<HashMap<SecretRef, SecretValue>>);
impl SecretStore for FakeSecrets {
    fn read(&self, reference: &SecretRef) -> Result<Option<SecretValue>> {
        self.0
            .lock()
            .unwrap()
            .get(reference)
            .map(|value| SecretValue::from_bytes(value.expose().to_vec()))
            .transpose()
    }
    fn write(&self, reference: &SecretRef, value: &SecretValue) -> Result<()> {
        self.0.lock().unwrap().insert(
            reference.clone(),
            SecretValue::from_bytes(value.expose().to_vec())?,
        );
        Ok(())
    }
    fn delete(&self, reference: &SecretRef) -> Result<()> {
        self.0.lock().unwrap().remove(reference);
        Ok(())
    }
}

struct Storage {
    directory: PathBuf,
    store: Arc<FileConnectionStore<FakeSecrets>>,
}
impl Storage {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "accordcode-server-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let store = Arc::new(
            FileConnectionStore::open(directory.join("storage"), FakeSecrets::default()).unwrap(),
        );
        Self { directory, store }
    }
    fn profile(&self, url: String, key: &[u8], protocol: ApiProtocol) -> ConnectionProfile {
        self.store
            .create(
                "dummy".to_owned(),
                url,
                protocol,
                vec!["dummy-model".to_owned()],
                &SecretValue::from_bytes(key.to_vec()).unwrap(),
            )
            .unwrap()
            .profile
    }
    async fn gateway(&self, profile: &ConnectionProfile) -> LocalGateway {
        LocalGateway::bind(
            self.store.clone(),
            profile.id.clone(),
            Duration::from_secs(2),
        )
        .await
        .unwrap()
    }
}
impl Drop for Storage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

#[derive(Clone)]
struct Captured {
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

enum Mode {
    Complete,
    Hold,
    Disconnect,
    WaitHeaders,
}
struct Mock {
    url: String,
    requests: Arc<Mutex<Vec<Captured>>>,
    closed: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

async fn read_request(socket: &mut TcpStream) -> Captured {
    let mut bytes = Vec::new();
    let end = loop {
        let mut buffer = [0; 4096];
        let size = socket.read(&mut buffer).await.unwrap();
        assert!(size > 0);
        bytes.extend_from_slice(&buffer[..size]);
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let headers = std::str::from_utf8(&bytes[..end]).unwrap();
    let path = headers
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    let headers: HashMap<_, _> = headers
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .map(|value| value.parse().unwrap())
        .unwrap_or(0);
    while bytes.len() < end + length {
        let mut buffer = [0; 4096];
        let size = socket.read(&mut buffer).await.unwrap();
        assert!(size > 0);
        bytes.extend_from_slice(&buffer[..size]);
    }
    Captured {
        path,
        headers,
        body: bytes[end..end + length].to_vec(),
    }
}

impl Mock {
    async fn new(mode: Mode, status: u16, body: Vec<u8>, extra: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let captured = requests.clone();
        let peer_closed = closed.clone();
        let task = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await;
                captured.lock().unwrap().push(request);
                if matches!(mode, Mode::WaitHeaders) {
                    let mut byte = [0];
                    let _ = socket.read(&mut byte).await;
                    peer_closed.store(true, Ordering::Release);
                    continue;
                }
                let header = format!(
                    "HTTP/1.1 {status} Mock\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n{extra}\r\n"
                );
                if socket.write_all(header.as_bytes()).await.is_err() {
                    continue;
                }
                for chunk in body.chunks(3) {
                    let mut encoded = format!("{:x}\r\n", chunk.len()).into_bytes();
                    encoded.extend_from_slice(chunk);
                    encoded.extend_from_slice(b"\r\n");
                    if socket.write_all(&encoded).await.is_err() {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                match mode {
                    Mode::Complete => {
                        let _ = socket.write_all(b"0\r\n\r\n").await;
                    }
                    Mode::Disconnect | Mode::WaitHeaders => {}
                    Mode::Hold => {
                        let mut byte = [0];
                        let _ = socket.read(&mut byte).await;
                        peer_closed.store(true, Ordering::Release);
                    }
                }
            }
        });
        Self {
            url,
            requests,
            closed,
            task,
        }
    }
    async fn wait_request(&self) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while self.requests.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
    async fn wait_closed(&self) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !self.closed.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
}
impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn client() -> Client {
    Client::builder().no_proxy().build().unwrap()
}
fn credential(gateway: &LocalGateway) -> HeaderValue {
    HeaderValue::from_bytes(gateway.process_token().expose()).unwrap()
}

#[tokio::test]
async fn two_connections_preserve_native_body_headers_and_tools_sse_without_key_mix() {
    let storage = Storage::new();
    let upstream = Mock::new(
        Mode::Complete,
        200,
        SSE.to_vec(),
        "anthropic-custom-response: preserved\r\n".to_owned(),
    )
    .await;
    let first = storage.profile(
        upstream.url.clone(),
        b"dummy-key-a",
        ApiProtocol::AnthropicMessages,
    );
    let mut second = storage.profile(
        upstream.url.clone(),
        b"dummy-key-b",
        ApiProtocol::AnthropicMessages,
    );
    second.client_profile = ClientProfile::ClaudeCode;
    storage.store.save(&second, None).unwrap();
    let gateway_a = storage.gateway(&first).await;
    let gateway_b = storage.gateway(&second).await;
    assert_ne!(gateway_a.base_url(), gateway_b.base_url());
    assert_ne!(
        gateway_a.process_token().expose(),
        gateway_b.process_token().expose()
    );
    for gateway in [&gateway_a, &gateway_b] {
        let response = client()
            .post(format!("{}/v1/messages?beta=true", gateway.base_url()))
            .header("x-api-key", credential(gateway))
            .header("content-type", "application/json")
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", "dummy-beta")
            .header("x-unknown-secret", "do-not-forward")
            .body(NATIVE)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["anthropic-custom-response"], "preserved");
        assert_eq!(response.bytes().await.unwrap().as_ref(), SSE);
    }
    let requests = upstream.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    for (request, key) in requests.iter().zip(["dummy-key-a", "dummy-key-b"]) {
        assert_eq!(request.body, NATIVE);
        assert_eq!(request.path, "/v1/messages?beta=true");
        assert_eq!(request.headers["x-api-key"], key);
        assert_eq!(request.headers["anthropic-beta"], "dummy-beta");
        assert!(!request.headers.contains_key("authorization"));
        assert!(!request.headers.contains_key("x-unknown-secret"));
    }
    let denied = client()
        .post(format!("{}/v1/messages", gateway_b.base_url()))
        .header("x-api-key", credential(&gateway_a))
        .body(NATIVE)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 401);
    gateway_a.shutdown().await.unwrap();
    gateway_b.shutdown().await.unwrap();
    storage.store.delete(&first.id).unwrap();
    storage.store.delete(&second.id).unwrap();
}

#[tokio::test]
async fn authentication_routes_models_and_openai_conversion_fail_before_upstream() {
    let storage = Storage::new();
    let upstream = Mock::new(Mode::Complete, 200, SSE.to_vec(), String::new()).await;
    let profile = storage.profile(
        upstream.url.clone(),
        b"dummy",
        ApiProtocol::AnthropicMessages,
    );
    let gateway = storage.gateway(&profile).await;
    for path in [
        "/unknown",
        "/v1/chat/completions",
        "/v1/messages?target=http://evil",
        "/v1/messages?beta=true&target=evil",
    ] {
        let response = client()
            .post(format!("{}{path}", gateway.base_url()))
            .header("x-api-key", credential(&gateway))
            .body(NATIVE)
            .send()
            .await
            .unwrap();
        assert!(response.status().is_client_error());
    }
    for request in [
        client()
            .post(format!("{}/v1/messages", gateway.base_url()))
            .body(NATIVE),
        client()
            .post(format!("{}/v1/messages", gateway.base_url()))
            .header("x-api-key", credential(&gateway))
            .header("origin", "http://evil")
            .body(NATIVE),
        client()
            .post(format!("{}/v1/messages", gateway.base_url()))
            .header("x-api-key", credential(&gateway))
            .header("host", "evil.example")
            .body(NATIVE),
    ] {
        assert_eq!(request.send().await.unwrap().status(), 401);
    }
    let mut unknown: Value = serde_json::from_slice(NATIVE).unwrap();
    unknown["model"] = serde_json::json!("not-allowed");
    assert_eq!(
        client()
            .post(format!("{}/v1/messages", gateway.base_url()))
            .header("x-api-key", credential(&gateway))
            .json(&unknown)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let unknown_id = ConnectionId::try_from("missing".to_owned()).unwrap();
    assert_eq!(
        LocalGateway::bind(storage.store.clone(), unknown_id, Duration::from_secs(1))
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::NotFound
    );
    assert!(upstream.requests.lock().unwrap().is_empty());
    gateway.shutdown().await.unwrap();
    for protocol in [
        ApiProtocol::OpenAiChatCompletions,
        ApiProtocol::OpenAiResponses,
    ] {
        let profile = storage.profile(upstream.url.clone(), b"dummy", protocol);
        let gateway = storage.gateway(&profile).await;
        let response = client()
            .post(format!("{}/v1/messages", gateway.base_url()))
            .header("x-api-key", credential(&gateway))
            .header("content-type", "application/json")
            .body(NATIVE)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 501);
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["type"],
            "unsupported_error"
        );
        gateway.shutdown().await.unwrap();
    }
    assert!(upstream.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn count_tokens_is_native_and_upstream_errors_redirects_are_redacted() {
    let storage = Storage::new();
    let count = Mock::new(
        Mode::Complete,
        200,
        b"{\"input_tokens\":7}".to_vec(),
        String::new(),
    )
    .await;
    let profile = storage.profile(
        count.url.clone(),
        b"dummy-upstream-secret",
        ApiProtocol::AnthropicMessages,
    );
    let gateway = storage.gateway(&profile).await;
    let response = client()
        .post(format!(
            "{}/v1/messages/count_tokens?beta=true",
            gateway.base_url()
        ))
        .header("x-api-key", credential(&gateway))
        .header("content-type", "application/json")
        .body(NATIVE)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.bytes().await.unwrap(),
        b"{\"input_tokens\":7}".as_slice()
    );
    assert_eq!(
        count.requests.lock().unwrap()[0].path,
        "/v1/messages/count_tokens?beta=true"
    );
    gateway.shutdown().await.unwrap();
    for status in [401, 429, 503, 307] {
        let upstream = Mock::new(
            Mode::Complete,
            status,
            b"dummy-upstream-secret".to_vec(),
            format!("Location: {}/stolen\r\n", count.url),
        )
        .await;
        let profile = storage.profile(
            upstream.url.clone(),
            b"dummy-upstream-secret",
            ApiProtocol::AnthropicMessages,
        );
        let gateway = storage.gateway(&profile).await;
        let response = client()
            .post(format!("{}/v1/messages", gateway.base_url()))
            .header("x-api-key", credential(&gateway))
            .header("content-type", "application/json")
            .body(NATIVE)
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status().as_u16(),
            if status == 307 { 502 } else { status }
        );
        assert!(!response.headers().contains_key("location"));
        assert!(
            !response
                .text()
                .await
                .unwrap()
                .contains("dummy-upstream-secret")
        );
        assert_eq!(upstream.requests.lock().unwrap().len(), 1);
        gateway.shutdown().await.unwrap();
    }
    assert_eq!(count.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn disconnect_and_shutdown_close_upstream_and_release_active_lease() {
    for shutdown in [false, true] {
        let storage = Storage::new();
        let upstream = Mock::new(
            Mode::Hold,
            200,
            b": native keepalive\n\n".to_vec(),
            String::new(),
        )
        .await;
        let profile = storage.profile(
            upstream.url.clone(),
            b"dummy",
            ApiProtocol::AnthropicMessages,
        );
        let gateway = storage.gateway(&profile).await;
        let mut response = client()
            .post(format!("{}/v1/messages", gateway.base_url()))
            .header("x-api-key", credential(&gateway))
            .header("content-type", "application/json")
            .body(NATIVE)
            .send()
            .await
            .unwrap();
        upstream.wait_request().await;
        assert!(response.chunk().await.unwrap().is_some());
        assert!(storage.store.delete(&profile.id).is_err());
        if shutdown {
            gateway.shutdown().await.unwrap();
            drop(response);
            upstream.wait_closed().await;
            storage.store.delete(&profile.id).unwrap();
        } else {
            drop(response);
            upstream.wait_closed().await;
            storage.store.delete(&profile.id).unwrap();
            gateway.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn interrupted_native_sse_is_not_replayed_or_reported_as_complete() {
    let storage = Storage::new();
    let upstream = Mock::new(Mode::Disconnect, 200, SSE[..200].to_vec(), String::new()).await;
    let profile = storage.profile(
        upstream.url.clone(),
        b"dummy",
        ApiProtocol::AnthropicMessages,
    );
    let gateway = storage.gateway(&profile).await;
    let response = client()
        .post(format!("{}/v1/messages", gateway.base_url()))
        .header("x-api-key", credential(&gateway))
        .header("content-type", "application/json")
        .body(NATIVE)
        .send()
        .await
        .unwrap();
    assert!(response.bytes().await.is_err());
    assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    gateway.shutdown().await.unwrap();
}

#[tokio::test]
async fn clean_http_eof_without_message_stop_and_native_timeout_are_errors() {
    for mode in [Mode::Complete, Mode::Hold] {
        let storage = Storage::new();
        let upstream = Mock::new(mode, 200, SSE[..200].to_vec(), String::new()).await;
        let profile = storage.profile(
            upstream.url.clone(),
            b"dummy",
            ApiProtocol::AnthropicMessages,
        );
        let gateway = LocalGateway::bind(
            storage.store.clone(),
            profile.id.clone(),
            Duration::from_millis(150),
        )
        .await
        .unwrap();
        let response = client()
            .post(format!("{}/v1/messages", gateway.base_url()))
            .header("x-api-key", credential(&gateway))
            .header("content-type", "application/json")
            .body(NATIVE)
            .send()
            .await
            .unwrap();
        assert!(response.bytes().await.is_err());
        gateway.shutdown().await.unwrap();
        storage.store.delete(&profile.id).unwrap();
        assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn client_disconnect_before_upstream_headers_cancels_pending_request() {
    let storage = Storage::new();
    let upstream = Mock::new(Mode::WaitHeaders, 200, Vec::new(), String::new()).await;
    let profile = storage.profile(
        upstream.url.clone(),
        b"dummy",
        ApiProtocol::AnthropicMessages,
    );
    let gateway = storage.gateway(&profile).await;
    let address = gateway.base_url().trim_start_matches("http://").to_owned();
    let mut socket = TcpStream::connect(&address).await.unwrap();
    let token = std::str::from_utf8(gateway.process_token().expose()).unwrap();
    let header = format!(
        "POST /v1/messages HTTP/1.1\r\nHost: {address}\r\nx-api-key: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        NATIVE.len()
    );
    socket.write_all(header.as_bytes()).await.unwrap();
    socket.write_all(NATIVE).await.unwrap();
    upstream.wait_request().await;
    assert!(storage.store.delete(&profile.id).is_err());
    drop(socket);
    upstream.wait_closed().await;
    storage.store.delete(&profile.id).unwrap();
    gateway.shutdown().await.unwrap();
}
