use std::{
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use accordcode_council::{
    Checkpoint,
    persistence::{HandoffStatus, SessionRecord, SessionStatus, SessionStore},
};

struct PrivateDirectory(PathBuf);

impl PrivateDirectory {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "accord-session-test-{}-{nonce}",
            std::process::id()
        ));
        DirBuilder::new().mode(0o700).create(&directory).unwrap();
        Self(directory)
    }
}

impl Drop for PrivateDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn saves_checkpoint_and_rejects_bad_version_after_reopening() {
    let directory = PrivateDirectory::new();
    let spec = serde_json::from_str(include_str!(
        "../../../tests/fixtures/council/two-connections.json"
    ))
    .unwrap();
    let record = SessionRecord {
        id: "council-a".into(),
        checkpoint: Checkpoint::new(&spec, "Take inventory").unwrap(),
        claude_session_id: Some("claude-session-a".into()),
        summary: None,
        status: SessionStatus::Stopped,
        handoff: HandoffStatus::None,
    };
    SessionStore::open(&directory.0)
        .unwrap()
        .save(&record)
        .unwrap();
    let store = SessionStore::open(&directory.0).unwrap();
    assert_eq!(store.list_ids().unwrap(), vec![record.id.clone()]);
    let saved = store.load(&record.id).unwrap();
    assert_eq!(saved.checkpoint.spec(), &spec);
    assert_eq!(saved.checkpoint.task(), "Take inventory");
    assert_eq!(saved.handoff_id(), "council-a-handoff");
    assert_eq!(saved.claude_session_id, record.claude_session_id);

    let path = directory.0.join("council-sessions/council-a.json");
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    json["version"] = serde_json::json!(42);
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    assert!(matches!(
        store.load(&record.id),
        Err(error) if error.message.contains("Unsupported")
    ));
    fs::write(&path, b"incomplete JSON").unwrap();
    assert!(store.load(&record.id).is_err());
    assert_eq!(fs::read(path).unwrap(), b"incomplete JSON");
}

#[test]
fn restores_uncertain_and_confirmed_handoffs_with_the_same_id() {
    let directory = PrivateDirectory::new();
    let spec = serde_json::from_str(include_str!(
        "../../../tests/fixtures/council/two-connections.json"
    ))
    .unwrap();
    let mut record = SessionRecord {
        id: "council-handoff-case".into(),
        checkpoint: Checkpoint::new(&spec, "Take inventory").unwrap(),
        claude_session_id: Some("claude-session-a".into()),
        summary: Some("Draft inventory plan".into()),
        status: SessionStatus::Ready,
        handoff: HandoffStatus::Started,
    };
    let id = record.handoff_id();
    for state in [HandoffStatus::Started, HandoffStatus::Confirmed] {
        record.handoff = state;
        SessionStore::open(&directory.0)
            .unwrap()
            .save(&record)
            .unwrap();
        let recovered = SessionStore::open(&directory.0)
            .unwrap()
            .load(&record.id)
            .unwrap();
        assert!(recovered.handoff == state);
        assert_eq!(recovered.handoff_id(), id);
        assert_eq!(recovered.summary, record.summary);
    }
}
