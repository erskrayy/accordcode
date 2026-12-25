use accordcode_domain::*;

fn model(connection: &str) -> ModelRef {
    ModelRef {
        connection_id: ConnectionId::try_from(connection.to_owned()).unwrap(),
        model_id: "local-model".into(),
    }
}

#[test]
fn identifiers_reject_paths_at_the_json_boundary() {
    for invalid in ["", "../keys", "with space", "a/b"] {
        let json = serde_json::to_string(invalid).unwrap();
        assert!(serde_json::from_str::<ConnectionId>(&json).is_err());
        assert!(serde_json::from_str::<SecretRef>(&json).is_err());
    }
}

#[test]
fn connection_json_contains_a_reference_and_defaults_the_client_profile() {
    let json = r#"{"id":"local-a","name":"Local A","base_url":"http://127.0.0.1:12345","protocol":"anthropic_messages","auth":{"type":"api_key","data":"local-a-key"},"model_ids":["local-model"]}"#;
    let profile: ConnectionProfile = serde_json::from_str(json).unwrap();
    assert_eq!(profile.client_profile, ClientProfile::Default);
    assert_eq!(
        profile.auth,
        Auth::ApiKey(SecretRef::try_from("local-a-key".to_owned()).unwrap())
    );
    let encoded = serde_json::to_string(&profile).unwrap();
    assert_eq!(
        serde_json::from_str::<ConnectionProfile>(&encoded).unwrap(),
        profile
    );
    let secret = SecretValue::from_bytes(b"dummy-local-value".to_vec()).unwrap();
    assert_eq!(format!("{secret:?}"), "SecretValue([REDACTED])");
    assert!(!encoded.contains("dummy-local-value"));
}

#[test]
fn council_rejects_duplicate_members_and_an_external_leader() {
    let mut spec = CouncilSpec {
        participants: vec![model("local-a"), model("local-b")],
        leader: model("local-a"),
        rounds: 1,
        limits: CouncilLimits {
            max_output_tokens_per_call: 100,
            max_total_tokens: 1000,
            timeout_ms: 1000,
        },
    };
    spec.validate().unwrap();
    spec.participants[1] = model("local-a");
    assert!(spec.validate().is_err());
    spec.participants[1] = model("local-b");
    spec.leader = model("local-c");
    assert!(spec.validate().is_err());
    spec.leader = model("local-a");
    spec.rounds = 0;
    assert!(spec.validate().is_err());
}

#[test]
fn stream_json_preserves_tool_fragments_finish_and_errors() {
    let events = vec![
        StreamEvent::TextDelta {
            block_index: 0,
            text: "hello".into(),
        },
        StreamEvent::ToolStart {
            block_index: 1,
            id: "call-1".into(),
            name: "Read".into(),
        },
        StreamEvent::ToolInputDelta {
            block_index: 1,
            partial_json: "{\"path\":".into(),
        },
        StreamEvent::ToolEnd { block_index: 1 },
        StreamEvent::Usage(Usage {
            input_tokens: 10,
            output_tokens: 2,
            cached_input_tokens: 0,
            reasoning_tokens: None,
            cache_write_tokens: 0,
        }),
        StreamEvent::Finished(FinishReason::ToolUse),
        StreamEvent::Error(AccordError {
            kind: ErrorKind::Unsupported,
            message: "Unsupported profile".into(),
        }),
        StreamEvent::Cancelled,
    ];
    for event in events {
        let encoded = serde_json::to_string(&event).unwrap();
        assert_eq!(
            serde_json::from_str::<StreamEvent>(&encoded).unwrap(),
            event
        );
    }
}

#[test]
fn cancellation_is_shared_and_a_bad_request_is_rejected() {
    let cancellation = Cancellation::default();
    let worker = cancellation.clone();
    worker.check().unwrap();
    cancellation.cancel();
    assert_eq!(worker.check().unwrap_err().kind, ErrorKind::Cancelled);
    let request = NormalizedRequest {
        model: model("local-a"),
        system: None,
        messages: vec![],
        tools: vec![],
        limits: RequestLimits {
            max_output_tokens: 100,
            timeout_ms: 1000,
        },
        temperature: None,
        reasoning_effort: Default::default(),
    };
    assert!(request.validate().is_err());
}
