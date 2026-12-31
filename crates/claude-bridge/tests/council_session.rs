#![cfg(feature = "council")]
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use accordcode_claude_bridge::CouncilUi;
use accordcode_connections::FileConnectionStore;
use accordcode_council::{
    Checkpoint,
    persistence::{HandoffStatus, SessionRecord, SessionStatus, SessionStore},
};
use accordcode_domain::{
    ApiProtocol, ClientProfile, ConnectionStore, CouncilLimits, CouncilSpec, ModelRef, Result,
    SecretRef, SecretStore, SecretValue,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

#[derive(Clone, Default)]
struct FakeSecrets {
    values: Arc<Mutex<HashMap<SecretRef, Vec<u8>>>>,
}

impl SecretStore for FakeSecrets {
    fn read(&self, reference: &SecretRef) -> Result<Option<SecretValue>> {
        self.values
            .lock()
            .unwrap()
            .get(reference)
            .map(|bytes| SecretValue::from_bytes(bytes.clone()))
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

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "accord-council-session-{}-{nonce}",
            std::process::id()
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

const CHAT_SSE: &str = concat!(
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"mock-council\"}}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],",
    "\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":4,\"total_tokens\":14}}\n\n",
    "data: [DONE]\n\n"
);

const ANTHROPIC_SSE: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"content\":[],",
    "\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"mock-council\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n"
);

async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<String> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    let header_end = loop {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
    };
    let headers = String::from_utf8_lossy(&bytes[..header_end]).into_owned();
    let length = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while bytes.len() < header_end + length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .map(str::to_owned)
}

async fn serve_mock(listener: TcpListener) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        tokio::spawn(async move {
            let Some(path) = read_request(&mut stream).await else {
                return;
            };
            let body = if path.ends_with("/chat/completions") {
                CHAT_SSE
            } else if path.ends_with("/messages") {
                ANTHROPIC_SSE
            } else {
                return;
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
    }
}

async fn dispatch(ui: &mut CouncilUi<FakeSecrets>, request: Value) -> Result<Value> {
    ui.dispatch(request.to_string().as_bytes())
}

#[tokio::test(flavor = "current_thread")]
async fn mixed_connections_restart_with_one_confirmed_handoff() {
    let directory = TestDirectory::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(serve_mock(listener));

    let secrets = FakeSecrets::default();
    let store = Arc::new(FileConnectionStore::open(directory.path(), secrets).unwrap());
    let key = SecretValue::from_bytes(b"fixture-key".to_vec()).unwrap();
    let anthropic = store
        .create(
            "Anthropic mock".into(),
            base_url.clone(),
            ApiProtocol::AnthropicMessages,
            vec!["model-a".into()],
            &key,
        )
        .unwrap()
        .profile;
    let chat = store
        .create(
            "Chat mock".into(),
            base_url,
            ApiProtocol::OpenAiChatCompletions,
            vec!["model-b".into()],
            &key,
        )
        .unwrap()
        .profile;
    let mut ui = CouncilUi::new(Arc::clone(&store), directory.path()).unwrap();
    let started = dispatch(
        &mut ui,
        json!({
            "op": "council_start",
            "task": "Compare two API connections",
            "participants": [
                {"connection_id": anthropic.id, "model_id": "model-a"},
                {"connection_id": chat.id, "model_id": "model-b"},
            ],
            "leader": 0,
            "rounds": 1,
        }),
    )
    .await
    .unwrap();
    assert_eq!(started["council"]["status"], "running");
    let id = started["council"]["id"].as_str().unwrap().to_owned();

    let completed = loop {
        let status = dispatch(&mut ui, json!({"op": "council_status"}))
            .await
            .unwrap();
        if status["council"]["status"] == "completed" {
            break status;
        }
        assert_eq!(
            status["council"]["status"], "running",
            "unexpected failure: {}",
            status["council"]["error"]
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(completed["council"]["summary"], "mock-council");
    assert_eq!(completed["council"]["phase"], "synthesis");
    assert!(
        completed["council"]["participants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|member| member["status"] == "completed")
    );
    assert_eq!(completed["council"]["handoff"], "none");
    assert_eq!(completed["handoff_id"], format!("{id}-handoff"));

    dispatch(
        &mut ui,
        json!({"op": "council_attach", "claude_session_id": "claude-session-a"}),
    )
    .await
    .unwrap();
    let begun = dispatch(
        &mut ui,
        json!({"op": "council_handoff_begin", "discussion_id": id}),
    )
    .await
    .unwrap();
    assert_eq!(begun["council"]["handoff"], "started");
    let handoff_id = begun["handoff_id"].as_str().unwrap().to_owned();
    assert_eq!(handoff_id, format!("{id}-handoff"));
    let confirmed = dispatch(
        &mut ui,
        json!({
            "op": "council_handoff_confirm",
            "discussion_id": id,
            "handoff_id": handoff_id,
        }),
    )
    .await
    .unwrap();
    assert_eq!(confirmed["council"]["handoff"], "confirmed");
    assert!(
        dispatch(
            &mut ui,
            json!({
                "op": "council_handoff_begin",
                "discussion_id": id,
                "retry_uncertain": true,
            }),
        )
        .await
        .is_err()
    );

    drop(ui);
    drop(store);
    let reopened =
        Arc::new(FileConnectionStore::open(directory.path(), FakeSecrets::default()).unwrap());
    let mut ui = CouncilUi::new(Arc::clone(&reopened), directory.path()).unwrap();
    let restored = dispatch(
        &mut ui,
        json!({"op": "council_restore", "discussion_id": id}),
    )
    .await
    .unwrap();
    assert_eq!(restored["council"]["status"], "completed");
    assert_eq!(restored["council"]["handoff"], "confirmed");
    assert_eq!(restored["council"]["summary"], "mock-council");
    assert!(
        restored["council"]["participants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|member| member["status"] == "completed")
    );
    let rejected = dispatch(
        &mut ui,
        json!({"op": "council_handoff_begin", "discussion_id": id}),
    )
    .await
    .unwrap_err();
    assert!(rejected.message.contains("already confirmed"));
    drop(ui);
    drop(reopened);
    server.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn different_client_profiles_complete_council_with_one_confirmed_handoff() {
    let directory = TestDirectory::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(serve_mock(listener));

    let secrets = FakeSecrets::default();
    let store = Arc::new(FileConnectionStore::open(directory.path(), secrets).unwrap());
    let key = SecretValue::from_bytes(b"fixture-key".to_vec()).unwrap();
    let default_connection = store
        .create(
            "Default mock".into(),
            base_url.clone(),
            ApiProtocol::AnthropicMessages,
            vec!["model-default".into()],
            &key,
        )
        .unwrap()
        .profile;
    let mut claude_connection = store
        .create(
            "Claude Code mock".into(),
            base_url,
            ApiProtocol::AnthropicMessages,
            vec!["model-claude".into()],
            &key,
        )
        .unwrap()
        .profile;
    claude_connection.client_profile = ClientProfile::ClaudeCode;
    let claude_connection = store.save(&claude_connection, None).unwrap().profile;
    assert_eq!(default_connection.client_profile, ClientProfile::Default);
    assert_eq!(claude_connection.client_profile, ClientProfile::ClaudeCode);

    let mut ui = CouncilUi::new(Arc::clone(&store), directory.path()).unwrap();
    let started = dispatch(
        &mut ui,
        json!({
            "op": "council_start",
            "task": "Compare two client profiles",
            "participants": [
                {"connection_id": default_connection.id, "model_id": "model-default"},
                {"connection_id": claude_connection.id, "model_id": "model-claude"},
            ],
            "leader": 0,
            "rounds": 1,
        }),
    )
    .await
    .unwrap();
    assert_eq!(started["council"]["status"], "running");
    let id = started["council"]["id"].as_str().unwrap().to_owned();

    let completed = loop {
        let status = dispatch(&mut ui, json!({"op": "council_status"}))
            .await
            .unwrap();
        if status["council"]["status"] == "completed" {
            break status;
        }
        assert_eq!(
            status["council"]["status"], "running",
            "unexpected failure: {}",
            status["council"]["error"]
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(completed["council"]["summary"], "mock-council");
    assert_eq!(completed["council"]["handoff"], "none");
    assert_eq!(completed["handoff_id"], format!("{id}-handoff"));
    assert!(
        completed["council"]["participants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|member| member["status"] == "completed")
    );

    dispatch(
        &mut ui,
        json!({"op": "council_attach", "claude_session_id": "claude-session-b"}),
    )
    .await
    .unwrap();
    let begun = dispatch(
        &mut ui,
        json!({"op": "council_handoff_begin", "discussion_id": id}),
    )
    .await
    .unwrap();
    assert_eq!(begun["council"]["handoff"], "started");
    let handoff_id = begun["handoff_id"].as_str().unwrap().to_owned();
    let confirmed = dispatch(
        &mut ui,
        json!({
            "op": "council_handoff_confirm",
            "discussion_id": id,
            "handoff_id": handoff_id,
        }),
    )
    .await
    .unwrap();
    assert_eq!(confirmed["council"]["handoff"], "confirmed");

    drop(ui);
    drop(store);
    let reopened =
        Arc::new(FileConnectionStore::open(directory.path(), FakeSecrets::default()).unwrap());
    let mut ui = CouncilUi::new(Arc::clone(&reopened), directory.path()).unwrap();
    let restored = dispatch(
        &mut ui,
        json!({"op": "council_restore", "discussion_id": id}),
    )
    .await
    .unwrap();
    assert_eq!(restored["council"]["status"], "completed");
    assert_eq!(restored["council"]["handoff"], "confirmed");
    assert_eq!(restored["council"]["summary"], "mock-council");
    assert!(
        restored["council"]["participants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|member| member["status"] == "completed")
    );
    let rejected = dispatch(
        &mut ui,
        json!({"op": "council_handoff_begin", "discussion_id": id}),
    )
    .await
    .unwrap_err();
    assert!(rejected.message.contains("already confirmed"));
    drop(ui);
    drop(reopened);
    server.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn restored_handoff_requires_explicit_retry_and_missing_inputs_stop_resume() {
    let directory = TestDirectory::new();
    let secrets = FakeSecrets::default();
    let store = Arc::new(FileConnectionStore::open(directory.path(), secrets.clone()).unwrap());
    let key = SecretValue::from_bytes(b"fixture-key".to_vec()).unwrap();
    let anthropic = store
        .create(
            "Anthropic mock".into(),
            "http://127.0.0.1:9/v1".into(),
            ApiProtocol::AnthropicMessages,
            vec!["model-a".into()],
            &key,
        )
        .unwrap()
        .profile;
    let chat = store
        .create(
            "Chat mock".into(),
            "http://127.0.0.1:9/v1".into(),
            ApiProtocol::OpenAiChatCompletions,
            vec!["model-b".into()],
            &key,
        )
        .unwrap()
        .profile;
    let anthropic_model = ModelRef {
        connection_id: anthropic.id.clone(),
        model_id: "model-a".into(),
    };
    let chat_model = ModelRef {
        connection_id: chat.id.clone(),
        model_id: "model-b".into(),
    };
    let spec = CouncilSpec {
        participants: vec![anthropic_model.clone(), chat_model.clone()],
        leader: anthropic_model,
        rounds: 1,
        limits: CouncilLimits {
            max_output_tokens_per_call: 1024,
            max_total_tokens: 80_000,
            timeout_ms: 180_000,
        },
    };
    let sessions = SessionStore::open(directory.path()).unwrap();
    let handoff_id = "council-recovery-handoff";
    sessions
        .save(&SessionRecord {
            id: handoff_id.into(),
            checkpoint: Checkpoint::new(&spec, "Compare options").unwrap(),
            claude_session_id: Some("claude-session-a".into()),
            summary: Some("Draft plan".into()),
            status: SessionStatus::Ready,
            handoff: HandoffStatus::Started,
        })
        .unwrap();

    let mut ui = CouncilUi::new(Arc::clone(&store), directory.path()).unwrap();
    let restored = dispatch(
        &mut ui,
        json!({"op": "council_restore", "discussion_id": handoff_id}),
    )
    .await
    .unwrap();
    assert_eq!(restored["council"]["handoff"], "started");
    let rejected = dispatch(
        &mut ui,
        json!({"op": "council_handoff_begin", "discussion_id": handoff_id}),
    )
    .await
    .unwrap_err();
    assert!(rejected.message.contains("uncertain"));
    let retried = dispatch(
        &mut ui,
        json!({
            "op": "council_handoff_begin",
            "discussion_id": handoff_id,
            "retry_uncertain": true,
        }),
    )
    .await
    .unwrap();
    assert_eq!(retried["council"]["handoff"], "started");
    let confirmed = dispatch(
        &mut ui,
        json!({
            "op": "council_handoff_confirm",
            "discussion_id": handoff_id,
            "handoff_id": "wrong-handoff",
        }),
    )
    .await;
    assert!(confirmed.is_err());
    dispatch(
        &mut ui,
        json!({
            "op": "council_handoff_confirm",
            "discussion_id": handoff_id,
            "handoff_id": retried["handoff_id"],
        }),
    )
    .await
    .unwrap();
    let raw = fs::read(
        directory
            .path()
            .join("council-sessions")
            .join(format!("{handoff_id}.json")),
    )
    .unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("fixture-key"));
    drop(ui);

    let mut ui = CouncilUi::new(Arc::clone(&store), directory.path()).unwrap();
    let restored = dispatch(
        &mut ui,
        json!({"op": "council_restore", "discussion_id": handoff_id}),
    )
    .await
    .unwrap();
    assert_eq!(restored["council"]["handoff"], "confirmed");
    let rejected = dispatch(
        &mut ui,
        json!({
            "op": "council_handoff_begin",
            "discussion_id": handoff_id,
            "retry_uncertain": true,
        }),
    )
    .await
    .unwrap_err();
    assert!(rejected.message.contains("already confirmed"));

    let stopped_id = "council-missing-handoff";
    sessions
        .save(&SessionRecord {
            id: stopped_id.into(),
            checkpoint: Checkpoint::new(&spec, "Retry task").unwrap(),
            claude_session_id: None,
            summary: None,
            status: SessionStatus::Stopped,
            handoff: HandoffStatus::None,
        })
        .unwrap();
    dispatch(
        &mut ui,
        json!({"op": "council_restore", "discussion_id": stopped_id}),
    )
    .await
    .unwrap();
    if let accordcode_domain::Auth::ApiKey(reference) = &anthropic.auth {
        secrets.values.lock().unwrap().remove(reference);
    }
    dispatch(&mut ui, json!({"op": "council_resume"}))
        .await
        .unwrap();
    let failed = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let status = dispatch(&mut ui, json!({"op": "council_status"}))
                .await
                .unwrap();
            if status["council"]["status"] != "running" {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(failed["council"]["status"], "failed");
    let members = failed["council"]["participants"].as_array().unwrap();
    assert!(members.iter().any(|member| {
        member["error"]
            .as_str()
            .is_some_and(|error| error.contains("key is missing"))
    }));
    assert_eq!(
        sessions
            .load(stopped_id)
            .unwrap()
            .checkpoint
            .usage()
            .output_tokens,
        0
    );

    store.delete(&chat.id).unwrap();
    dispatch(
        &mut ui,
        json!({"op": "council_restore", "discussion_id": stopped_id}),
    )
    .await
    .unwrap();
    let path = directory
        .path()
        .join("council-sessions")
        .join(format!("{stopped_id}.json"));
    let before = fs::read(&path).unwrap();
    let missing = dispatch(&mut ui, json!({"op": "council_resume"}))
        .await
        .unwrap_err();
    assert!(missing.message.contains("connection no longer exists"));
    assert_eq!(fs::read(path).unwrap(), before);
}
