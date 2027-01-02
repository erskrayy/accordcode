use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use accordcode_connections::{FileConnectionStore, validate_profile};
use accordcode_domain::{
    AccordError, ApiProtocol, Auth, ClientProfile, ConnectionId, ConnectionProfile,
    ConnectionStore, ErrorKind, Result, SecretRef, SecretStore, SecretValue,
};

const FIRST: &[u8] = b"dummy-first-api-key";
const SECOND: &[u8] = b"dummy-second-api-key";

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "accordcode-storage-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        Self(directory)
    }

    fn data(&self) -> PathBuf {
        self.0.join("data")
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct FakeState {
    values: Mutex<HashMap<SecretRef, SecretValue>>,
    fail_read: AtomicBool,
    fail_write: AtomicBool,
    fail_delete: AtomicBool,
    partial_write: AtomicBool,
    move_after_write: Mutex<Option<(PathBuf, PathBuf)>>,
}

#[derive(Clone, Default)]
struct FakeSecretStore(Arc<FakeState>);

fn backend_error() -> AccordError {
    AccordError {
        kind: ErrorKind::Storage,
        message: "dummy-first-api-key backend error".to_owned(),
    }
}

impl SecretStore for FakeSecretStore {
    fn read(&self, reference: &SecretRef) -> Result<Option<SecretValue>> {
        if self.0.fail_read.load(Ordering::Relaxed) {
            return Err(backend_error());
        }
        self.0
            .values
            .lock()
            .unwrap()
            .get(reference)
            .map(|value| SecretValue::from_bytes(value.expose().to_vec()))
            .transpose()
    }

    fn write(&self, reference: &SecretRef, value: &SecretValue) -> Result<()> {
        let fail = self.0.fail_write.load(Ordering::Relaxed);
        if !fail || self.0.partial_write.load(Ordering::Relaxed) {
            self.0.values.lock().unwrap().insert(
                reference.clone(),
                SecretValue::from_bytes(value.expose().to_vec())?,
            );
        }
        if let Some((source, destination)) = self.0.move_after_write.lock().unwrap().take() {
            fs::rename(&source, destination).unwrap();
            fs::write(source, b"simulated inaccessible directory").unwrap();
        }
        if fail { Err(backend_error()) } else { Ok(()) }
    }

    fn delete(&self, reference: &SecretRef) -> Result<()> {
        if self.0.fail_delete.load(Ordering::Relaxed) {
            return Err(backend_error());
        }
        self.0.values.lock().unwrap().remove(reference);
        Ok(())
    }
}

fn key(bytes: &[u8]) -> SecretValue {
    SecretValue::from_bytes(bytes.to_vec()).unwrap()
}

fn create(store: &FileConnectionStore<FakeSecretStore>, value: &[u8]) -> ConnectionProfile {
    store
        .create(
            "Same name".to_owned(),
            "https://api.example.test/v1".to_owned(),
            ApiProtocol::OpenAiResponses,
            vec!["manual-model/v9".to_owned()],
            &key(value),
        )
        .unwrap()
        .profile
}

#[test]
fn basic_refresh_keeps_extended_metadata_only_for_unchanged_models() {
    use accordcode_domain::{ModelCache, ModelInfo, ModelMetadata};
    let dir = TestDirectory::new();
    let store = FileConnectionStore::open(dir.data(), FakeSecretStore::default()).unwrap();
    let p = create(&store, FIRST);
    let cache = ModelCache {
        fetched_at: 5,
        models: vec![ModelInfo {
            display_name: None,
            id: "fixture".into(),
            context_window: None,
            price_in: None,
            price_out: None,
            free: false,
        }],
    };
    let catalog = std::collections::BTreeMap::from([(
        "fixture".into(),
        ModelMetadata {
            max_output: Some(512),
            ..Default::default()
        },
    )]);
    store.save_catalog(&p, cache, catalog.clone()).unwrap();
    let mut updated = store.get(&p.id).unwrap().unwrap();
    updated.model_cache.as_mut().unwrap().fetched_at = 6;
    store.save(&updated, None).unwrap();
    assert_eq!(store.effective_catalog(&p.id).unwrap(), catalog);
    assert_eq!(store.get(&p.id).unwrap().unwrap(), updated);
    updated.model_cache.as_mut().unwrap().models[0].context_window = Some(4096);
    store.save(&updated, None).unwrap();
    assert!(store.effective_catalog(&p.id).unwrap().is_empty());
}

#[test]
fn catalog_is_atomic_survives_restart_and_invalidates_on_endpoint_change() {
    use accordcode_domain::{ModelCache, ModelInfo, ModelMetadata};
    let dir = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(dir.data(), secrets.clone()).unwrap();
    let p = create(&store, FIRST);
    let model = &p.model_ids[0];
    let cache = ModelCache {
        fetched_at: 5,
        models: vec![ModelInfo {
            display_name: None,
            id: model.clone(),
            context_window: None,
            price_in: None,
            price_out: None,
            free: false,
        }],
    };
    let catalog = std::collections::BTreeMap::from([(
        model.clone(),
        ModelMetadata {
            tools: Some(true),
            max_output: Some(512),
            ..Default::default()
        },
    )]);
    store
        .set_model_override(
            &p.id,
            model,
            Some(ModelMetadata {
                tools: Some(false),
                ..Default::default()
            }),
        )
        .unwrap();
    store
        .save_catalog(&p, cache.clone(), catalog.clone())
        .unwrap();
    assert!(
        store
            .save_catalog(&p, cache.clone(), catalog.clone())
            .is_err()
    );
    drop(store);
    let store = FileConnectionStore::open(dir.data(), secrets).unwrap();
    let current = store.get(&p.id).unwrap().unwrap();
    assert_eq!(current.model_cache.as_ref(), Some(&cache));
    let path = dir.data().join("connections.json");
    let before = fs::read(&path).unwrap();
    let mut wrong = cache.clone();
    wrong.models[0].id = "unrelated".into();
    assert!(
        store
            .save_catalog(&current, wrong, catalog.clone())
            .is_err()
    );
    let mut older = cache.clone();
    older.fetched_at -= 1;
    assert!(
        store
            .save_catalog(&current, older, catalog.clone())
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    let effective = store.effective_catalog(&p.id).unwrap();
    assert_eq!(
        (effective[model].tools, effective[model].max_output),
        (Some(false), Some(512))
    );
    store.set_model_override(&p.id, model, None).unwrap();
    assert_eq!(store.effective_catalog(&p.id).unwrap(), catalog);
    let backup = dir.0.join("backup");
    store.backup(&backup).unwrap();
    let target =
        FileConnectionStore::open(dir.0.join("target"), FakeSecretStore::default()).unwrap();
    target.restore(&backup).unwrap();
    assert_eq!(target.effective_catalog(&p.id).unwrap(), catalog);
    target
        .set_model_override(
            &p.id,
            model,
            Some(ModelMetadata {
                tools: Some(false),
                ..Default::default()
            }),
        )
        .unwrap();
    target.clear_catalog(&p.id).unwrap();
    let cleared = target.effective_catalog(&p.id).unwrap();
    assert_eq!(
        (cleared[model].tools, cleared[model].max_output),
        (Some(false), None)
    );
    assert!(target.get(&p.id).unwrap().unwrap().model_cache.is_none());
    let mut changed = current.clone();
    changed.base_url = "https://other.example.test/v1".into();
    store.save(&changed, None).unwrap();
    assert!(store.save_catalog(&current, cache, catalog).is_err());
    assert!(store.effective_catalog(&p.id).unwrap().is_empty());
    assert!(store.get(&p.id).unwrap().unwrap().model_cache.is_none());
}

#[test]
fn overrides_survive_restart_and_merge_without_crossing_connections() {
    use accordcode_domain::ModelMetadata;
    let a = TestDirectory::new();
    let b = TestDirectory::new();
    let vault = FakeSecretStore::default();
    let source = FileConnectionStore::open(a.data(), vault.clone()).unwrap();
    let first = create(&source, FIRST);
    let other = create(&source, SECOND);
    let model = &first.model_ids[0];
    let settings = ModelMetadata {
        tools: Some(false),
        input: Some(0.),
        max_output: Some(512),
        ..Default::default()
    };
    source
        .set_model_override(&first.id, model, Some(settings.clone()))
        .unwrap();
    assert!(
        source
            .set_model_override(
                &first.id,
                model,
                Some(ModelMetadata {
                    input: Some(f64::NAN),
                    ..Default::default()
                })
            )
            .is_err()
    );
    drop(source);
    let source = FileConnectionStore::open(a.data(), vault.clone()).unwrap();
    assert!(source.model_overrides(&other.id).unwrap().is_empty());
    assert_eq!(source.model_overrides(&first.id).unwrap()[model], settings);
    let file = a.0.join("export");
    source.backup(&file).unwrap();
    let target = FileConnectionStore::open(b.data(), vault).unwrap();
    let preview = target.preview_import(&file).unwrap();
    assert_eq!(
        preview.incoming_overrides(&first.id).unwrap()[model],
        settings
    );
    target.import_missing(preview).unwrap();
    assert_eq!(target.model_overrides(&first.id).unwrap()[model], settings);
    target.set_model_override(&first.id, model, None).unwrap();
    target
        .import_missing(target.preview_import(&file).unwrap())
        .unwrap();
    assert!(target.model_overrides(&first.id).unwrap().is_empty());
    source.delete(&first.id).unwrap();
    assert!(source.model_overrides(&first.id).is_err());
    let json: serde_json::Value =
        serde_json::from_slice(&fs::read(a.data().join("connections.json")).unwrap()).unwrap();
    assert_eq!(json["version"], 1);
    assert!(json.get("model_overrides").is_none());
}

#[test]
fn sign_out_detaches_key_before_failed_cleanup_and_keeps_inflight_snapshot() {
    let dir = TestDirectory::new();
    let vault = FakeSecretStore::default();
    let store = FileConnectionStore::open(dir.data(), vault.clone()).unwrap();
    let profile = create(&store, FIRST);
    let lease = store.acquire(&profile.id).unwrap();
    vault.0.fail_delete.store(true, Ordering::Relaxed);
    assert!(store.sign_out(&profile).is_err());
    assert!(store.cleanup_pending().unwrap());
    assert!(store.acquire(&profile.id).is_err());
    assert_eq!(lease.secret().expose(), FIRST);
    drop(lease);
    vault.0.fail_delete.store(false, Ordering::Relaxed);
    store.retry_cleanup().unwrap();
    assert!(vault.0.values.lock().unwrap().is_empty());
    assert!(store.get(&profile.id).unwrap().is_some());
}

#[test]
fn independent_connections_restart_defaults_and_redaction() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let first = create(&store, FIRST);
    let mut second = create(&store, SECOND);
    assert_ne!(first.id, second.id);
    assert_ne!(first.auth, second.auth);
    assert_eq!(first.base_url, second.base_url);
    assert_eq!(first.client_profile, ClientProfile::Default);
    second.client_profile = ClientProfile::ClaudeCode;
    second.protocol = ApiProtocol::AnthropicMessages;
    store.put(&second).unwrap();
    assert_eq!(store.acquire(&first.id).unwrap().secret().expose(), FIRST);
    assert_eq!(store.acquire(&second.id).unwrap().secret().expose(), SECOND);
    let metadata = fs::read_to_string(directory.data().join("connections.json")).unwrap();
    let diagnostics = format!(
        "{first:?} {second:?} {:?} {:?}",
        key(FIRST),
        store.acquire(&first.id).unwrap()
    );
    for value in [FIRST, SECOND] {
        let text = std::str::from_utf8(value).unwrap();
        assert!(!metadata.contains(text));
        assert!(!diagnostics.contains(text));
    }
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&metadata).unwrap()["version"],
        1
    );
    assert_eq!(
        fs::metadata(directory.data()).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(directory.data().join("connections.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let second_instance = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    assert_eq!(second_instance.get(&first.id).unwrap(), Some(first.clone()));
    assert_eq!(
        second_instance.get(&second.id).unwrap(),
        Some(second.clone())
    );
    assert_eq!(second_instance.list().unwrap().len(), 2);
    drop(store);
    let store = FileConnectionStore::open(directory.data(), secrets).unwrap();
    assert_eq!(store.get(&first.id).unwrap(), Some(first));
    assert_eq!(store.get(&second.id).unwrap(), Some(second));
    assert_eq!(store.list().unwrap().len(), 2);
}

#[test]
fn edits_rotation_and_active_tasks_keep_independent_snapshots() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let mut profile = create(&store, FIRST);
    let original_auth = profile.auth.clone();
    profile.name = "Renamed".to_owned();
    profile.client_profile = ClientProfile::Codex;
    assert_eq!(
        store.save(&profile, None).unwrap().profile.auth,
        original_auth
    );
    let first_task = store.acquire(&profile.id).unwrap();
    let second_task = store.acquire(&profile.id).unwrap();
    let saved = store.save(&profile, Some(&key(SECOND))).unwrap();
    assert!(!saved.cleanup_pending);
    assert_eq!(saved.profile.id, profile.id);
    assert_ne!(saved.profile.auth, original_auth);
    assert_eq!(secrets.0.values.lock().unwrap().len(), 1);
    assert_eq!(first_task.secret().expose(), FIRST);
    assert_eq!(
        store.acquire(&profile.id).unwrap().secret().expose(),
        SECOND
    );
    assert!(
        store
            .delete(&profile.id)
            .unwrap_err()
            .message
            .contains("active")
    );
    drop(first_task);
    assert!(store.delete(&profile.id).is_err());
    drop(second_task);
    store.delete(&profile.id).unwrap();
    store.delete(&profile.id).unwrap();
    assert!(store.get(&profile.id).unwrap().is_none());
    assert!(secrets.0.values.lock().unwrap().is_empty());
}

#[test]
fn unavailable_store_never_persists_plaintext_and_partial_writes_are_recoverable() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    secrets.0.fail_write.store(true, Ordering::Relaxed);
    secrets.0.partial_write.store(true, Ordering::Relaxed);
    secrets.0.fail_delete.store(true, Ordering::Relaxed);
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let error = store
        .create(
            "Name".to_owned(),
            "https://example.test".to_owned(),
            ApiProtocol::OpenAiChatCompletions,
            vec!["manual".to_owned()],
            &key(FIRST),
        )
        .unwrap_err();
    assert!(!format!("{error:?} {error}").contains(std::str::from_utf8(FIRST).unwrap()));
    assert!(store.list().unwrap().is_empty());
    assert!(store.cleanup_pending().unwrap());
    assert_eq!(secrets.0.values.lock().unwrap().len(), 1);
    let bytes = fs::read(directory.data().join("connections.json")).unwrap();
    assert!(
        !String::from_utf8(bytes)
            .unwrap()
            .contains(std::str::from_utf8(FIRST).unwrap())
    );
    drop(store);
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    assert!(store.retry_cleanup().is_err());
    secrets.0.fail_delete.store(false, Ordering::Relaxed);
    store.retry_cleanup().unwrap();
    assert!(!store.cleanup_pending().unwrap());
    assert!(secrets.0.values.lock().unwrap().is_empty());
}

#[test]
fn failed_rotation_keeps_the_original_key() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let profile = create(&store, FIRST);
    secrets.0.fail_write.store(true, Ordering::Relaxed);
    assert!(store.save(&profile, Some(&key(SECOND))).is_err());
    assert_eq!(store.get(&profile.id).unwrap(), Some(profile.clone()));
    assert_eq!(store.acquire(&profile.id).unwrap().secret().expose(), FIRST);
    assert_eq!(secrets.0.values.lock().unwrap().len(), 1);
    assert!(!store.cleanup_pending().unwrap());
}

#[test]
fn metadata_failure_after_key_write_recovers_using_the_journal() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let profile = create(&store, FIRST);
    let moved = directory.0.join("moved");
    *secrets.0.move_after_write.lock().unwrap() = Some((directory.data(), moved.clone()));
    assert!(store.save(&profile, Some(&key(SECOND))).is_err());
    // The storage path was moved out from under this instance; reopening the
    // moved directory must recover the journaled state.
    assert!(store.get(&profile.id).is_err());
    assert_eq!(secrets.0.values.lock().unwrap().len(), 2);
    drop(store);
    let store = FileConnectionStore::open(moved, secrets.clone()).unwrap();
    assert_eq!(store.get(&profile.id).unwrap(), Some(profile.clone()));
    assert!(store.cleanup_pending().unwrap());
    store.retry_cleanup().unwrap();
    assert_eq!(store.acquire(&profile.id).unwrap().secret().expose(), FIRST);
    assert_eq!(secrets.0.values.lock().unwrap().len(), 1);
}

#[test]
fn metadata_write_failure_preserves_the_previous_file_and_does_not_write_keys() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let mut profile = create(&store, FIRST);
    let original = fs::read(directory.data().join("connections.json")).unwrap();
    let moved = directory.0.join("moved");
    fs::rename(directory.data(), &moved).unwrap();
    fs::write(directory.data(), b"simulated directory failure").unwrap();
    profile.name = "Changed".to_owned();
    assert!(store.save(&profile, Some(&key(SECOND))).is_err());
    assert_eq!(fs::read(moved.join("connections.json")).unwrap(), original);
    assert!(store.get(&profile.id).is_err());
    assert_eq!(secrets.0.values.lock().unwrap().len(), 1);
}

#[test]
fn cleanup_failures_are_explicit_and_survive_restart() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let profile = create(&store, FIRST);
    secrets.0.fail_delete.store(true, Ordering::Relaxed);
    let saved = store.save(&profile, Some(&key(SECOND))).unwrap();
    assert!(saved.cleanup_pending);
    assert_eq!(
        store.acquire(&profile.id).unwrap().secret().expose(),
        SECOND
    );
    drop(store);
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    assert!(store.cleanup_pending().unwrap());
    let error = store.delete(&profile.id).unwrap_err();
    assert!(error.message.contains("Connection deleted"));
    assert!(!error.message.contains(std::str::from_utf8(FIRST).unwrap()));
    assert!(store.get(&profile.id).unwrap().is_none());
    secrets.0.fail_delete.store(false, Ordering::Relaxed);
    store.retry_cleanup().unwrap();
    assert!(secrets.0.values.lock().unwrap().is_empty());
}

#[test]
fn missing_and_unavailable_keys_do_not_break_metadata_edits() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let mut profile = create(&store, FIRST);
    secrets.0.fail_read.store(true, Ordering::Relaxed);
    assert!(
        !store
            .acquire(&profile.id)
            .unwrap_err()
            .message
            .contains(std::str::from_utf8(FIRST).unwrap())
    );
    profile.name = "Offline edit".to_owned();
    store.put(&profile).unwrap();
    secrets.0.fail_read.store(false, Ordering::Relaxed);
    secrets.0.values.lock().unwrap().clear();
    assert!(
        store
            .acquire(&profile.id)
            .unwrap_err()
            .message
            .contains("missing")
    );
}

#[test]
fn references_cannot_be_shared_or_changed_without_a_new_key() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets).unwrap();
    let first = create(&store, FIRST);
    let mut second = first.clone();
    second.id = ConnectionId::try_from("another-connection".to_owned()).unwrap();
    assert!(store.put(&second).is_err());
    let mut changed = first.clone();
    changed.auth = Auth::ApiKey(SecretRef::try_from("forged-reference".to_owned()).unwrap());
    assert!(store.put(&changed).is_err());
    assert_eq!(store.list().unwrap(), vec![first]);
}

#[test]
fn validates_urls_models_protocols_profiles_and_keys_without_echoing_inputs() {
    let directory = TestDirectory::new();
    let store = FileConnectionStore::open(directory.data(), FakeSecretStore::default()).unwrap();
    let profile = create(&store, FIRST);
    for url in [
        "not a URL",
        "https:///",
        "https:example.test",
        "file:///tmp/key",
        "https://user:dummy-first-api-key@example.test",
        "https://example.test?key=dummy-first-api-key",
        "https://example.test#dummy-first-api-key",
        "http://api.example.test",
        "https://example.test/\n",
        "https://example.test/\\path",
    ] {
        let mut invalid = profile.clone();
        invalid.base_url = url.to_owned();
        let error = store.put(&invalid).unwrap_err();
        assert!(!format!("{error:?} {error}").contains(std::str::from_utf8(FIRST).unwrap()));
    }
    for url in [
        "https://example.test:9443/custom/v1",
        "http://127.0.0.1:8123/v1",
        "http://[::1]:8123",
        "http://localhost:8123",
    ] {
        let mut valid = profile.clone();
        valid.base_url = url.to_owned();
        validate_profile(&valid).unwrap();
    }
    for models in [
        vec![],
        vec!["".to_owned()],
        vec![" ".to_owned()],
        vec!["model\n".to_owned()],
    ] {
        let mut invalid = profile.clone();
        invalid.model_ids = models;
        assert!(store.put(&invalid).is_err());
    }
    let mut json = serde_json::to_value(&profile).unwrap();
    json.as_object_mut().unwrap().remove("client_profile");
    assert_eq!(
        serde_json::from_value::<ConnectionProfile>(json.clone())
            .unwrap()
            .client_profile,
        ClientProfile::Default
    );
    json["protocol"] = serde_json::json!("unknown_protocol");
    assert!(serde_json::from_value::<ConnectionProfile>(json.clone()).is_err());
    json["protocol"] = serde_json::json!("open_ai_responses");
    json["client_profile"] = serde_json::json!("unknown_profile");
    assert!(serde_json::from_value::<ConnectionProfile>(json).is_err());
    for bytes in [
        b" ".as_slice(),
        b"dummy\nheader".as_slice(),
        b"dummy\0header".as_slice(),
    ] {
        assert!(store.save(&profile, Some(&key(bytes))).is_err());
    }
    assert!(store.save(&profile, Some(&key(&vec![b'x'; 8192]))).is_err());
    assert!(SecretValue::from_bytes(Vec::new()).is_err());
}

#[test]
fn corrupt_unknown_versions_and_live_cleanup_references_are_not_overwritten() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let profile = create(&store, FIRST);
    drop(store);
    let documents = [
        "{dummy-first-api-key".to_owned(),
        serde_json::json!({"version": 999, "connections": [], "pending_cleanup": []}).to_string(),
        serde_json::json!({"version": 1, "connections": [profile.clone(), profile.clone()], "pending_cleanup": []}).to_string(),
        serde_json::json!({"version": 1, "connections": [profile.clone()], "pending_cleanup": [match &profile.auth { Auth::ApiKey(reference) => reference.as_str(), _ => unreachable!() }]}).to_string(),
    ];
    for document in documents {
        let path = directory.data().join("connections.json");
        fs::write(&path, &document).unwrap();
        let error = match FileConnectionStore::open(directory.data(), secrets.clone()) {
            Err(error) => error,
            Ok(_) => panic!("invalid metadata accepted"),
        };
        assert!(!error.message.contains(std::str::from_utf8(FIRST).unwrap()));
        assert_eq!(fs::read_to_string(path).unwrap(), document);
    }
}

#[test]
fn multiple_sessions_share_storage_and_private_files_are_required() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let first = create(&store, FIRST);
    let other = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();

    // An open lease in one session must not lock out another session.
    let lease = store.acquire(&first.id).unwrap();
    let other_store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    assert_eq!(other_store.get(&first.id).unwrap(), Some(first.clone()));
    drop(lease);

    // Concurrent sessions see each other's edits instead of overwriting stale state.
    let second = other
        .create(
            "Second".to_owned(),
            "https://api.example.test/v1".to_owned(),
            ApiProtocol::OpenAiResponses,
            vec!["manual-model/v9".to_owned()],
            &key(SECOND),
        )
        .unwrap()
        .profile;
    let mut renamed = first.clone();
    renamed.name = "Renamed".to_owned();
    store.save(&renamed, None).unwrap();
    let visible = other_store.list().unwrap();
    assert_eq!(visible.len(), 2);
    assert!(visible.iter().any(|entry| entry.id == second.id));
    assert!(visible.iter().any(|entry| entry.name == "Renamed"));
    let linked = directory.0.join("linked");
    std::os::unix::fs::symlink(directory.data(), &linked).unwrap();
    assert!(FileConnectionStore::open(linked, secrets).is_err());
}

#[test]
fn selected_connection_survives_restart_and_clears_on_delete() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let first = create(&store, FIRST);
    let second = create(&store, SECOND);
    assert_eq!(store.selected_connection().unwrap(), None);

    store.select_connection(&second.id).unwrap();
    drop(store);
    let store = FileConnectionStore::open(directory.data(), secrets).unwrap();
    assert_eq!(
        store.selected_connection().unwrap(),
        Some(second.id.clone())
    );
    store.delete(&second.id).unwrap();
    assert_eq!(store.selected_connection().unwrap(), None);
    assert!(store.get(&first.id).unwrap().is_some());
}

#[test]
fn confirmed_api_deletion_is_exact_leased_and_cleanup_aware() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let target = create(&store, FIRST);
    let other = create(&store, SECOND);
    store.select_connection(&target.id).unwrap();
    let mut renamed = target.clone();
    renamed.name = "Changed after review".into();
    let current = store
        .edit_if_current(&target, &renamed, None)
        .unwrap()
        .profile;
    assert!(store.delete_if_current(&target).is_err());
    let lease = store.acquire(&target.id).unwrap();
    assert!(store.delete_if_current(&current).is_err());
    let sibling_store = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    assert!(sibling_store.delete_if_current(&current).is_err());
    assert_eq!(
        store.selected_connection().unwrap(),
        Some(target.id.clone())
    );
    drop(lease);
    secrets.0.fail_delete.store(true, Ordering::Relaxed);
    let deleted = store.delete_if_current(&current).unwrap();
    assert!(deleted.cleanup_pending);
    assert!(deleted.active_connection.is_none());
    assert!(store.get(&target.id).unwrap().is_none());
    assert!(store.get(&other.id).unwrap().is_some());
    assert!(store.delete_if_current(&current).is_err());
    secrets.0.fail_delete.store(false, Ordering::Relaxed);
    store.retry_cleanup().unwrap();
    assert!(!store.cleanup_pending().unwrap());
    assert_eq!(store.acquire(&other.id).unwrap().secret().expose(), SECOND);
    assert_eq!(store.selected_connection().unwrap(), None);
}

#[test]
fn metadata_backup_round_trip_needs_rekey() {
    let source_directory = TestDirectory::new();
    let target_directory = TestDirectory::new();
    let source_secrets = FakeSecretStore::default();
    let source = FileConnectionStore::open(source_directory.data(), source_secrets).unwrap();
    let profile = create(&source, FIRST);
    source.select_connection(&profile.id).unwrap();
    let backup = source_directory.0.join("connections-backup.json");

    source.backup(&backup).unwrap();
    let bytes = fs::read(&backup).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains(std::str::from_utf8(FIRST).unwrap()));
    assert_eq!(
        fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let target_secrets = FakeSecretStore::default();
    let target = FileConnectionStore::open(target_directory.data(), target_secrets).unwrap();
    target.restore(&backup).unwrap();
    let restored = target.get(&profile.id).unwrap().unwrap();
    assert_ne!(restored.auth, profile.auth);
    assert_eq!(
        restored,
        ConnectionProfile {
            auth: restored.auth.clone(),
            ..profile.clone()
        }
    );
    assert_eq!(
        target.selected_connection().unwrap(),
        Some(profile.id.clone())
    );
    assert!(target.acquire(&profile.id).is_err());

    let rotated = target.save(&profile, Some(&key(FIRST))).unwrap().profile;
    assert_ne!(rotated.auth, profile.auth);
    assert_eq!(
        target.acquire(&profile.id).unwrap().secret().expose(),
        FIRST
    );
}

#[test]
fn metadata_backup_preserves_cleanup_and_restore_target() {
    let source_directory = TestDirectory::new();
    let target_directory = TestDirectory::new();
    let source_secrets = FakeSecretStore::default();
    let source =
        FileConnectionStore::open(source_directory.data(), source_secrets.clone()).unwrap();
    let profile = create(&source, FIRST);
    source_secrets.0.fail_delete.store(true, Ordering::Relaxed);
    assert!(source.delete(&profile.id).is_err());
    let backup = source_directory.0.join("connections-backup.json");
    assert!(source.backup(&backup).is_err());
    assert!(!backup.exists());
    source_secrets.0.fail_delete.store(false, Ordering::Relaxed);
    source.retry_cleanup().unwrap();
    source.backup(&backup).unwrap();

    let target_secrets = FakeSecretStore::default();
    let target = FileConnectionStore::open(target_directory.data(), target_secrets).unwrap();
    let existing = create(&target, SECOND);
    assert!(target.restore(&backup).is_err());
    assert_eq!(target.list().unwrap(), vec![existing]);
}

#[test]
fn metadata_backup_rejects_symlinks_and_invalid_documents() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets).unwrap();
    let backup = directory.0.join("connections-backup.json");
    fs::write(&backup, b"not json").unwrap();
    fs::set_permissions(&backup, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(store.restore(&backup).is_err());

    let linked = directory.0.join("linked-backup.json");
    std::os::unix::fs::symlink(&backup, &linked).unwrap();
    assert!(store.restore(&linked).is_err());
    assert!(store.backup(&linked).is_err());
}

#[test]
fn legacy_user_agent_metadata_remains_backup_compatible() {
    let source_dir = TestDirectory::new();
    let target_dir = TestDirectory::new();
    let source = FileConnectionStore::open(source_dir.data(), FakeSecretStore::default()).unwrap();
    let mut profile = create(&source, FIRST);
    profile
        .headers
        .insert("user-Agent".into(), "codex_cli_rs (AccordCode)".into());
    source.save(&profile, None).unwrap();
    let backup = source_dir.0.join("legacy.json");
    source.backup(&backup).unwrap();
    let bytes = fs::read(&backup).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains(std::str::from_utf8(FIRST).unwrap()));
    let target = FileConnectionStore::open(target_dir.data(), FakeSecretStore::default()).unwrap();
    target.restore(&backup).unwrap();
    let restored = target.list().unwrap().remove(0);
    assert_eq!(restored.headers, profile.headers);
    assert!(!restored.has_custom_headers());
    assert!(
        target.acquire(&restored.id).is_err(),
        "no key exported to restored metadata"
    );
}

#[test]
fn metadata_backup_rejects_custom_headers() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let store = FileConnectionStore::open(directory.data(), secrets).unwrap();
    let mut profile = create(&store, FIRST);
    let backup = directory.0.join("connections-backup.json");
    for name in [
        "Authorization",
        "X-API-Key",
        "X-Custom-Auth",
        "X-Credential",
        "X-Secret",
        "Cookie",
    ] {
        profile.headers.clear();
        profile.headers.insert(
            name.to_owned(),
            format!("Bearer {}", std::str::from_utf8(FIRST).unwrap()),
        );
        store.save(&profile, None).unwrap();

        let error = store.backup(&backup).unwrap_err();
        assert!(
            error
                .message
                .to_ascii_lowercase()
                .contains("custom headers")
        );
        assert!(!backup.exists());
    }
}

#[test]
fn delete_observes_leases_from_other_store_instances() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let first = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let second = FileConnectionStore::open(directory.data(), secrets).unwrap();
    let profile = create(&first, FIRST);
    let unrelated = create(&first, SECOND);
    let lease = first.acquire(&profile.id).unwrap();

    assert!(second.delete(&unrelated.id).is_ok());
    assert!(second.delete(&profile.id).is_err());
    drop(lease);
    second.delete(&profile.id).unwrap();
}

#[test]
fn restore_observes_leases_from_other_store_instances() {
    let directory = TestDirectory::new();
    let secrets = FakeSecretStore::default();
    let first = FileConnectionStore::open(directory.data(), secrets.clone()).unwrap();
    let second = FileConnectionStore::open(directory.data(), secrets).unwrap();
    let profile = create(&first, FIRST);
    let lease = first.acquire(&profile.id).unwrap();
    let empty = serde_json::json!({
        "version": 1,
        "connections": [],
        "pending_cleanup": []
    });
    fs::write(
        directory.data().join("connections.json"),
        serde_json::to_vec(&empty).unwrap(),
    )
    .unwrap();
    let backup = directory.0.join("connections-backup.json");
    fs::write(&backup, serde_json::to_vec(&empty).unwrap()).unwrap();
    fs::set_permissions(&backup, fs::Permissions::from_mode(0o600)).unwrap();

    assert!(second.restore(&backup).is_err());
    drop(lease);
    second.restore(&backup).unwrap();
}

#[test]
fn restore_rejects_a_symlinked_parent_directory() {
    let source_directory = TestDirectory::new();
    let target_directory = TestDirectory::new();
    let source =
        FileConnectionStore::open(source_directory.data(), FakeSecretStore::default()).unwrap();
    create(&source, FIRST);
    let real = source_directory.0.join("real");
    fs::create_dir(&real).unwrap();
    let backup = real.join("connections-backup.json");
    source.backup(&backup).unwrap();
    let linked = source_directory.0.join("linked");
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    let target =
        FileConnectionStore::open(target_directory.data(), FakeSecretStore::default()).unwrap();

    assert!(
        target
            .restore(linked.join("connections-backup.json"))
            .is_err()
    );
}

#[test]
fn restore_rejects_fifo_without_blocking() {
    let directory = TestDirectory::new();
    let store = FileConnectionStore::open(directory.data(), FakeSecretStore::default()).unwrap();
    let fifo = directory.0.join("backup.fifo");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();

    assert!(store.restore(&fifo).is_err());
}

#[test]
fn backup_rejects_fifo_parent_without_blocking() {
    let directory = TestDirectory::new();
    let store = FileConnectionStore::open(directory.data(), FakeSecretStore::default()).unwrap();
    let fifo = directory.0.join("parent.fifo");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();

    assert!(store.backup(fifo.join("connections-backup.json")).is_err());
}

#[test]
fn preview_skips_conflicts_rejects_stale_targets_and_isolates_shared_vault() {
    let a = TestDirectory::new();
    let b = TestDirectory::new();
    let vault = FakeSecretStore::default();
    let source = FileConnectionStore::open(a.data(), vault.clone()).unwrap();
    let target = FileConnectionStore::open(b.data(), vault).unwrap();
    let first = create(&source, FIRST);
    let file = a.0.join("export");
    source.backup(&file).unwrap();
    let plan = target.preview_import(&file).unwrap();
    assert_eq!(plan.additions(), std::slice::from_ref(&first.id));
    let local = create(&target, SECOND);
    target.select_connection(&local.id).unwrap();
    assert!(target.import_missing(plan).is_err());
    assert_eq!(target.list().unwrap(), vec![local.clone()]);
    target
        .import_missing(target.preview_import(&file).unwrap())
        .unwrap();
    assert_eq!(
        target.selected_connection().unwrap(),
        Some(local.id.clone())
    );
    assert!(target.acquire(&first.id).is_err());
    let again = target.preview_import(&file).unwrap();
    assert_eq!(again.conflicts(), std::slice::from_ref(&first.id));
    assert!(again.additions().is_empty());
    target.import_missing(again).unwrap();
    target.delete(&first.id).unwrap();
    assert_eq!(source.acquire(&first.id).unwrap().secret().expose(), FIRST);
    assert_eq!(target.acquire(&local.id).unwrap().secret().expose(), SECOND);
}

#[test]
fn conditional_connection_edit_keeps_key_and_rejects_stale_updates() {
    let dir = TestDirectory::new();
    let store = FileConnectionStore::open(dir.data(), FakeSecretStore::default()).unwrap();
    let old = create(&store, FIRST);
    let mut edited = old.clone();
    edited.name = "Updated on phone".to_owned();
    edited.model_ids = vec!["deepseek-flash".to_owned()];
    let saved = store.edit_if_current(&old, &edited, None).unwrap().profile;
    assert_eq!(saved.id, old.id);
    assert_eq!(saved.auth, old.auth);
    assert_eq!(store.acquire(&saved.id).unwrap().secret().expose(), FIRST);
    assert_eq!(store.list().unwrap().len(), 1);
    let mut stale = old.clone();
    stale.name = "Stale overwrite".to_owned();
    assert!(
        store
            .edit_if_current(&old, &stale, Some(&key(SECOND)))
            .is_err()
    );
    assert_eq!(
        store.get(&saved.id).unwrap().unwrap().name,
        "Updated on phone"
    );
    assert_eq!(store.acquire(&saved.id).unwrap().secret().expose(), FIRST);
    let mut changed = saved.clone();
    changed.name = "Rotated".to_owned();
    let current = store
        .edit_if_current(&saved, &changed, Some(&key(SECOND)))
        .unwrap()
        .profile;
    assert_ne!(current.auth, saved.auth);
    assert_eq!(
        store.acquire(&current.id).unwrap().secret().expose(),
        SECOND
    );
    assert!(store.edit_if_current(&saved, &changed, None).is_err());
}

#[test]
fn chatgpt_registration_records_are_scoped_nonexportable_and_unusable_as_api_keys() {
    let dir = TestDirectory::new();
    let vault = FakeSecretStore::default();
    let store = FileConnectionStore::open(dir.data(), vault.clone()).unwrap();
    let api = create(&store, FIRST);
    store.select_connection(&api.id).unwrap();
    let a: ConnectionId = "acctA".to_owned().try_into().unwrap();
    let b: ConnectionId = "acctB".to_owned().try_into().unwrap();
    // Opaque fixtures for the store boundary; OIDC exchange tests use signed tokens.
    let pa = store
        .set_plan_record(
            &a,
            None,
            "A".into(),
            vec!["one".into()],
            true,
            &key(b"recordA"),
        )
        .unwrap();
    let pb = store
        .set_plan_record(
            &b,
            None,
            "B".into(),
            vec!["two".into()],
            true,
            &key(b"recordB"),
        )
        .unwrap();
    assert_eq!(store.selected_connection().unwrap(), Some(api.id.clone()));
    assert_eq!(store.plan_record(&a).unwrap().1.expose(), b"recordA");
    assert_eq!(store.plan_record(&b).unwrap().1.expose(), b"recordB");
    assert!(store.acquire(&a).is_err());
    assert!(store.put(&pa).is_err());
    assert!(store.delete(&a).is_err());
    let mut substitute = pa.clone();
    if let Auth::ChatGptPlan(reference) = &pa.auth {
        substitute.auth = Auth::ApiKey(reference.clone());
    }
    assert!(validate_profile(&substitute).is_err());
    let mut redirected = pa.clone();
    redirected.base_url = "https://attacker.invalid/".into();
    assert!(validate_profile(&redirected).is_err());
    let backup = dir.0.join("meta.json");
    store.backup(&backup).unwrap();
    let text = fs::read_to_string(backup).unwrap();
    assert!(!text.contains("acctA") && !text.contains("acctB") && !text.contains("recordA"));
    assert!(text.contains(api.id.as_str()));
    store.refresh_plan_record(&pa, &key(b"renewedA")).unwrap();
    assert_eq!(store.plan_record(&a).unwrap().1.expose(), b"renewedA");
    assert_eq!(store.plan_record(&b).unwrap().1.expose(), b"recordB");
    store.select_connection(&a).unwrap();
    let out = store
        .set_plan_record(
            &a,
            Some(&pa.auth),
            "A".into(),
            vec![],
            false,
            &key(b"retainedRegistration"),
        )
        .unwrap();
    assert!(store.selected_connection().unwrap().is_none());
    assert!(
        store
            .set_plan_record(
                &a,
                Some(&pa.auth),
                "A".into(),
                vec![],
                true,
                &key(b"staleCallback")
            )
            .is_err()
    );
    assert!(store.refresh_plan_record(&pa, &key(b"oldRefresh")).is_err());
    assert_eq!(store.get(&b).unwrap(), Some(pb));
    assert_ne!(pa.auth, out.auth);
    assert_eq!(store.acquire(&api.id).unwrap().secret().expose(), FIRST);
}

#[test]
fn chatgpt_host_identifier_is_stable_across_reopen_and_never_follows_a_symlink() {
    use std::os::unix::fs::symlink;
    let dir = TestDirectory::new();
    let store = FileConnectionStore::open(dir.data(), FakeSecretStore::default()).unwrap();
    let host = "urn:uuid:7260ada1-9cfc-4251-884a-f93d36d676ad";
    let next = "urn:uuid:459e8d85-54a5-4e31-b68d-33529ebb2026";
    assert_eq!(store.plan_host_id(host).unwrap(), host);
    assert_eq!(store.plan_host_id(next).unwrap(), host);
    let path = dir.data().join(".chatgpt-host");
    fs::remove_file(&path).unwrap();
    symlink(dir.0.join("missing"), path).unwrap();
    assert!(store.plan_host_id(next).is_err());
}

#[test]
fn chatgpt_refresh_lock_serializes_only_the_same_registration_across_instances() {
    let dir = TestDirectory::new();
    let vault = FakeSecretStore::default();
    let a = FileConnectionStore::open(dir.data(), vault.clone()).unwrap();
    let b = FileConnectionStore::open(dir.data(), vault).unwrap();
    let one: ConnectionId = "one".to_owned().try_into().unwrap();
    let two: ConnectionId = "two".to_owned().try_into().unwrap();
    let first = a.plan_lock(&one).unwrap();
    let _independent = b.plan_lock(&two).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let join = std::thread::spawn(move || {
        let _next = b.plan_lock(&one).unwrap();
        tx.send(()).unwrap();
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(100))
            .is_err()
    );
    drop(first);
    rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
    join.join().unwrap();
}
