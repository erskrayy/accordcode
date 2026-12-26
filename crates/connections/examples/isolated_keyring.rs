//! Run only via tests/isolated-keyring.sh inside a disposable D-Bus session.
use accordcode_connections::{FileConnectionStore, SecretToolStore};
use accordcode_domain::{ApiProtocol, ConnectionStore, SecretValue};
use std::process::Command;

fn main() {
    assert_eq!(
        std::env::var("ACCORDCODE_DISPOSABLE_KEYRING").as_deref(),
        Ok("yes")
    );
    let store = FileConnectionStore::open(
        std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("metadata"),
        SecretToolStore::default(),
    )
    .unwrap();
    if std::env::args().nth(1).as_deref() == Some("cleanup") {
        store.retry_cleanup().unwrap();
        assert!(!store.cleanup_pending().unwrap());
        return;
    }
    let key = |data: &str| SecretValue::from_bytes(data.as_bytes().to_vec()).unwrap();
    let p = store
        .create(
            "temporary".into(),
            "http://127.0.0.1:1".into(),
            ApiProtocol::OpenAiChatCompletions,
            vec!["fixture".into()],
            &key("fake-one"),
        )
        .unwrap()
        .profile;
    assert_eq!(store.acquire(&p.id).unwrap().secret().expose(), b"fake-one");
    store.save(&p, Some(&key("fake-two"))).unwrap();
    assert_eq!(store.acquire(&p.id).unwrap().secret().expose(), b"fake-two");
    assert!(
        Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.secrets",
                "--object-path",
                "/org/freedesktop/secrets",
                "--method",
                "org.freedesktop.Secret.Service.Lock",
                "['/org/freedesktop/secrets/collection/login']"
            ])
            .status()
            .unwrap()
            .success()
    );
    assert!(store.acquire(&p.id).is_err());
    assert!(store.delete(&p.id).is_err());
    assert!(store.cleanup_pending().unwrap());
    assert!(store.list().unwrap().is_empty());
}
