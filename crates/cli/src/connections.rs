use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    sync::Arc,
    time::Duration,
};

use accordcode_connections::{FileConnectionStore, SaveOutcome, SecretToolStore};
use accordcode_domain::{
    AccordError, ApiProtocol, ClientProfile, ConnectionId, ConnectionProfile, ConnectionStore,
    Result, SecretValue,
};
use nix::sys::termios::{LocalFlags, SetArg, Termios, tcgetattr, tcsetattr};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};
use zeroize::Zeroizing;

pub type Store = FileConnectionStore<SecretToolStore>;

const FRAME_LIMIT: u64 = 65_536;
const HELP: &str = "Usage: accordcode connections <storage-directory> [list | add | edit <id> | rekey <id> | delete <id> | activate <id> | user-agent <id> <default|codex|claude_code|open_code> | model <id> <model-id> | check <id> | test <id> | retry-cleanup | backup <path> | restore <path>]";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    op: String,
    id: Option<ConnectionId>,
    name: Option<String>,
    base_url: Option<String>,
    protocol: Option<ApiProtocol>,
    client_profile: Option<ClientProfile>,
    model_ids: Option<Vec<String>>,
    model_id: Option<String>,
}

fn io_failure(_: io::Error) -> AccordError {
    AccordError::invalid("Connection manager I/O failed")
}

fn load(store: &Store, id: &ConnectionId) -> Result<ConnectionProfile> {
    store
        .get(id)?
        .ok_or_else(|| AccordError::invalid("Unknown connection ID"))
}

pub fn set_user_agent(store: &Store, id: &ConnectionId, preset: &str) -> Result<SaveOutcome> {
    let old = load(store, id)?;
    let mut edited = old.clone();
    edited.set_user_agent_preset(preset)?;
    store.edit_if_current(&old, &edited, None)
}

fn saved(outcome: SaveOutcome) -> &'static str {
    if outcome.cleanup_pending {
        "Connection saved; secret cleanup pending. Run retry-cleanup after closing Claude."
    } else {
        "Connection saved"
    }
}

async fn apply(store: &Store, request: Request) -> Result<String> {
    if request.op == "list" {
        return Ok("Connections loaded".to_owned());
    }
    let id = request
        .id
        .ok_or_else(|| AccordError::invalid("Connection ID required"))?;
    let mut profile = load(store, &id)?;
    match request.op.as_str() {
        "edit" => {
            profile.name = request.name.unwrap_or(profile.name);
            profile.base_url = request.base_url.unwrap_or(profile.base_url);
            profile.protocol = request.protocol.unwrap_or(profile.protocol);
            profile.client_profile = request.client_profile.unwrap_or(profile.client_profile);
            profile.model_ids = request.model_ids.unwrap_or(profile.model_ids);
            Ok(saved(store.save(&profile, None)?).to_owned())
        }
        "delete" => {
            store.delete(&id)?;
            Ok("Connection deleted".to_owned())
        }
        "activate" => {
            store.select_connection(&id)?;
            Ok("Selected for the next launch without an explicit connection ID".to_owned())
        }
        "model" => {
            let model = request
                .model_id
                .ok_or_else(|| AccordError::invalid("Model ID required"))?;
            if let Some(position) = profile.model_ids.iter().position(|id| *id == model) {
                let model = profile.model_ids.remove(position);
                profile.model_ids.insert(0, model);
            } else if profile
                .model_cache
                .as_ref()
                .is_some_and(|cache| cache.models.iter().any(|entry| entry.id == model))
            {
                profile.model_ids.insert(0, model);
            } else {
                return Err(AccordError::invalid(
                    "Model is not configured for this connection",
                ));
            }
            Ok(saved(store.save(&profile, None)?).to_owned())
        }
        "check" | "test" => {
            let lease = store.acquire(&id)?;
            let fetch = accordcode_gateway::check_connection_detailed(&lease).await?;
            drop(lease);
            let mut updated = profile;
            updated.model_cache = Some(accordcode_domain::ModelCache {
                models: fetch.models.clone(),
                fetched_at: crate::session::unix_seconds(),
            });
            let current = updated.model_ids.first().map(String::as_str);
            updated.model_ids = crate::models::model_ids_with_preferred(&fetch.models, current);
            store.save(&updated, None)?;
            let headers = accordcode_gateway::headers::last_effective_headers()
                .into_iter()
                .map(|(name, value)| format!("{name}: {value}"))
                .collect::<Vec<_>>()
                .join(" · ");
            Ok(format!(
                "OK · {} models from {} · effective headers: {headers}",
                fetch.models.len(),
                fetch.url
            ))
        }
        _ => Err(AccordError::invalid("Unknown connection operation")),
    }
}

fn snapshot(store: &Store, message: &str) -> Result<Value> {
    let connections: Vec<_> = store
        .list()?
        .into_iter()
        .map(|profile| {
            json!({
                "id": profile.id,
                "name": profile.name,
                "base_url": profile.base_url,
                "protocol": profile.protocol,
                "client_profile": profile.client_profile,
                "user_agent": profile.user_agent_preset(),
                "model_ids": profile.model_ids,
            })
        })
        .collect();
    Ok(json!({
        "ok": true,
        "message": message,
        "active_id": store.selected_connection()?,
        "connections": connections,
        "cleanup_pending": store.cleanup_pending()?,
    }))
}

async fn respond(store: &Store, running: &ConnectionId, frame: &[u8]) -> Value {
    let result = async {
        let request: Request = serde_json::from_slice(frame)
            .map_err(|_| AccordError::invalid("Invalid connection request"))?;
        if request.op == "delete" && request.id.as_ref() == Some(running) {
            return Err(AccordError::invalid(
                "Close Claude before deleting its connection",
            ));
        }
        let message = apply(store, request).await?;
        snapshot(store, &message)
    }
    .await;
    result.unwrap_or_else(|error| json!({"ok": false, "message": error.message}))
}

pub async fn serve(listener: UnixListener, store: Arc<Store>, running: ConnectionId) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let mut frame = Vec::new();
        let mut reader = tokio::io::BufReader::new((&mut stream).take(FRAME_LIMIT));
        let read = reader.read_until(b'\n', &mut frame);
        if !matches!(
            tokio::time::timeout(Duration::from_secs(2), read).await,
            Ok(Ok(_))
        ) || !frame.ends_with(b"\n")
        {
            continue;
        }
        let line = format!("{}\n", respond(&store, &running, &frame).await);
        let _ =
            tokio::time::timeout(Duration::from_secs(2), stream.write_all(line.as_bytes())).await;
    }
}

async fn relay(socket: &Path) -> Result<()> {
    let mut frame = Vec::new();
    BufReader::new(io::stdin().take(FRAME_LIMIT))
        .read_until(b'\n', &mut frame)
        .map_err(io_failure)?;
    if !frame.ends_with(b"\n") {
        return Err(AccordError::invalid(
            "Expected one newline-terminated connection request",
        ));
    }
    let mut stream = UnixStream::connect(socket).await.map_err(io_failure)?;
    stream.write_all(&frame).await.map_err(io_failure)?;
    let mut reply = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), stream.read_to_end(&mut reply))
        .await
        .map_err(|_| AccordError::invalid("Connection manager timed out"))?
        .map_err(io_failure)?;
    if !reply.ends_with(b"\n") {
        return Err(AccordError::invalid(
            "Connection manager closed without a response",
        ));
    }
    io::stdout().write_all(&reply).map_err(io_failure)
}

struct HiddenInput<'a> {
    terminal: &'a File,
    original: Termios,
}

impl Drop for HiddenInput<'_> {
    fn drop(&mut self) {
        let _ = tcsetattr(self.terminal, SetArg::TCSAFLUSH, &self.original);
    }
}

fn read_key() -> Result<SecretValue> {
    let mut terminal = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|_| AccordError::invalid("API key entry requires a controlling terminal"))?;
    let original =
        tcgetattr(&terminal).map_err(|_| AccordError::invalid("Cannot read terminal settings"))?;
    let mut hidden = original.clone();
    hidden.local_flags.insert(LocalFlags::ICANON);
    hidden
        .local_flags
        .remove(LocalFlags::ECHO | LocalFlags::ECHONL | LocalFlags::ISIG | LocalFlags::IEXTEN);
    tcsetattr(&terminal, SetArg::TCSAFLUSH, &hidden)
        .map_err(|_| AccordError::invalid("Cannot disable terminal echo"))?;
    let guard = HiddenInput {
        terminal: &terminal,
        original,
    };
    (&terminal)
        .write_all(b"API key (hidden): ")
        .map_err(io_failure)?;
    let mut key = Zeroizing::new(vec![0; 4096]);
    let read = (&terminal).read(&mut key).map_err(io_failure);
    drop(guard);
    terminal.write_all(b"\n").map_err(io_failure)?;
    let len = read?;
    // Reject a full canonical input buffer, which may have discarded bytes.
    if len == 0 || len == key.len() || key[len - 1] != b'\n' {
        return Err(AccordError::invalid("Key entry cancelled or too long"));
    }
    key.truncate(len - 1);
    SecretValue::from_bytes(std::mem::take(&mut *key))
}

fn prompt(label: &str, current: &str) -> Result<String> {
    if current.is_empty() {
        eprint!("{label}: ");
    } else {
        eprint!("{label} [{current}]: ");
    }
    io::stderr().flush().map_err(io_failure)?;
    let mut input = String::new();
    if io::stdin().read_line(&mut input).map_err(io_failure)? == 0 {
        return Err(AccordError::invalid("Connection edit cancelled"));
    }
    let input = input.trim();
    Ok(if input.is_empty() { current } else { input }.to_owned())
}

fn ask_choice<T: serde::de::DeserializeOwned>(label: &str, default: &str) -> Result<T> {
    serde_json::from_value(json!(prompt(label, default)?))
        .map_err(|_| AccordError::invalid("Invalid protocol or client profile"))
}

fn configure(store: &Store, existing: Option<ConnectionProfile>) -> Result<String> {
    let name = prompt("Name", existing.as_ref().map_or("", |p| &p.name))?;
    let url = prompt("Base URL", existing.as_ref().map_or("", |p| &p.base_url))?;
    let protocol = ask_choice(
        "Protocol (anthropic_messages / open_ai_chat_completions / open_ai_responses)",
        match existing.as_ref().map(|p| p.protocol) {
            Some(ApiProtocol::OpenAiChatCompletions) => "open_ai_chat_completions",
            Some(ApiProtocol::OpenAiResponses) => "open_ai_responses",
            _ => "anthropic_messages",
        },
    )?;
    let models = existing
        .as_ref()
        .map_or_else(String::new, |p| p.model_ids.join(", "));
    let models: Vec<_> = prompt("Model IDs, comma-separated (first is default)", &models)?
        .split(',')
        .map(|model| model.trim().to_owned())
        .collect();
    if let Some(mut profile) = existing {
        let client_profile = ask_choice(
            "Profile (default / claude_code / codex / open_code)",
            match profile.client_profile {
                ClientProfile::Default => "default",
                ClientProfile::ClaudeCode => "claude_code",
                ClientProfile::Codex => "codex",
                ClientProfile::OpenCode => "open_code",
            },
        )?;
        profile.name = name;
        profile.base_url = url;
        profile.protocol = protocol;
        profile.model_ids = models;
        profile.client_profile = client_profile;
        return Ok(saved(store.save(&profile, None)?).to_owned());
    }
    Ok(saved(store.create(name, url, protocol, models, &read_key()?)?).to_owned())
}

pub async fn command(storage: &Path, args: &[OsString]) -> Result<()> {
    if let [op, socket] = args
        && op == "--rpc-socket"
    {
        return relay(Path::new(socket)).await;
    }
    let store = Store::open(storage, SecretToolStore::default())?;
    if let [op, path] = args
        && (op == "backup" || op == "restore")
    {
        let message = if op == "backup" {
            store.backup(Path::new(path))?;
            "Backup written; API keys were not exported"
        } else {
            store.restore(Path::new(path))?;
            "Connection metadata restored; rekey each connection before use"
        };
        println!("{message}");
        return Ok(());
    }
    let arguments = args
        .iter()
        .map(|arg| {
            arg.to_str()
                .ok_or_else(|| AccordError::invalid("Connection arguments must be valid UTF-8"))
        })
        .collect::<Result<Vec<_>>>()?;
    // Native dialog only. Keep credentials out of argv, the HTTP API and the WebView.
    if let ["add-stdin", name, url, protocol, models] = arguments.as_slice() {
        let protocol = serde_json::from_value(json!(protocol))
            .map_err(|_| AccordError::invalid("Invalid protocol"))?;
        let models = models.split(',').map(|m| m.trim().to_owned()).collect();
        let key = piped_key(io::stdin().lock())?;
        let outcome = store.create(name.to_string(), url.to_string(), protocol, models, &key)?;
        return store.select_connection(&outcome.profile.id);
    }
    if arguments == ["list-json"] {
        let mut data = snapshot(&store, "")?;
        data["capabilities"] = json!({
            "api_protocols": [
                [ApiProtocol::OpenAiChatCompletions, "OpenAI Chat Completions"],
                [ApiProtocol::OpenAiResponses, "OpenAI Responses"],
                [ApiProtocol::AnthropicMessages, "Anthropic Messages"]
            ],
            "native_clients": []
        });
        println!("{data}");
        return Ok(());
    }
    operate(&store, &arguments).await
}

pub async fn operate(store: &Store, arguments: &[&str]) -> Result<()> {
    let message = match arguments {
        [] | ["list"] => {
            let active = store.selected_connection()?;
            for profile in store.list()? {
                let marker = if active.as_ref() == Some(&profile.id) {
                    "*"
                } else {
                    " "
                };
                println!(
                    "{marker} {}  {}  {}  {:?}  {:?}  {}",
                    profile.id.as_str(),
                    profile.name,
                    profile.base_url,
                    profile.protocol,
                    profile.client_profile,
                    profile.model_ids.join(", ")
                );
            }
            if store.cleanup_pending()? {
                println!("Secret cleanup pending. Run retry-cleanup.");
            }
            return Ok(());
        }
        ["add"] => configure(store, None)?,
        ["edit", id] => configure(
            store,
            Some(load(store, &ConnectionId::try_from((*id).to_owned())?)?),
        )?,
        ["rekey", id] => {
            let profile = load(store, &ConnectionId::try_from((*id).to_owned())?)?;
            saved(store.save(&profile, Some(&read_key()?))?).to_owned()
        }
        ["retry-cleanup"] => {
            store.retry_cleanup()?;
            "Secret cleanup complete".to_owned()
        }
        ["backup", path] => {
            store.backup(Path::new(*path))?;
            "Backup written; API keys were not exported".to_owned()
        }
        ["restore", path] => {
            store.restore(Path::new(*path))?;
            "Connection metadata restored; rekey each connection before use".to_owned()
        }
        [op @ ("delete" | "activate" | "check" | "test"), id] => {
            let request = serde_json::from_value(json!({"op": op, "id": id}))
                .map_err(|_| AccordError::invalid("Invalid connection ID"))?;
            apply(store, request).await?
        }
        ["user-agent", id, preset] => saved(set_user_agent(
            store,
            &ConnectionId::try_from((*id).to_owned())?,
            preset,
        )?)
        .to_owned(),
        ["model", id, model] => {
            let request =
                serde_json::from_value(json!({"op": "model", "id": id, "model_id": model}))
                    .map_err(|_| AccordError::invalid("Invalid connection ID"))?;
            apply(store, request).await?
        }
        _ => return Err(AccordError::invalid(HELP)),
    };
    println!("{message}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn backup_and_restore_commands_use_metadata_only_storage() {
        let directory = tempfile::tempdir().unwrap();
        let storage = directory.path().join("source");
        let store = Store::open(&storage, SecretToolStore::default()).unwrap();
        let backup = directory.path().join("connections-backup.json");
        operate(&store, &["backup", backup.to_str().unwrap()])
            .await
            .unwrap();
        assert!(backup.exists());

        let target =
            Store::open(directory.path().join("target"), SecretToolStore::default()).unwrap();
        operate(&target, &["restore", backup.to_str().unwrap()])
            .await
            .unwrap();
        assert!(target.list().unwrap().is_empty());
    }

    #[test]
    fn connection_help_includes_backup_and_restore() {
        assert!(HELP.contains("backup <path>"));
        assert!(HELP.contains("restore <path>"));
    }

    #[tokio::test]
    async fn backup_command_preserves_non_utf8_paths() {
        use std::os::unix::ffi::OsStringExt;

        let directory = tempfile::tempdir().unwrap();
        let storage = directory.path().join("source");
        let backup = directory
            .path()
            .join(OsString::from_vec(b"backup-\xff".to_vec()));
        let arguments = vec![OsString::from("backup"), backup.clone().into_os_string()];

        command(&storage, &arguments).await.unwrap();
        assert!(backup.exists());
    }
}

fn piped_key(input: impl Read) -> Result<SecretValue> {
    let mut bytes = Zeroizing::new(Vec::new());
    input
        .take(4096)
        .read_to_end(&mut bytes)
        .map_err(io_failure)?;
    if bytes.len() == 4096 || bytes.iter().any(u8::is_ascii_control) {
        return Err(AccordError::invalid("Invalid or oversized key"));
    }
    SecretValue::from_bytes(std::mem::take(&mut *bytes))
}

#[test]
fn desktop_key_is_one_bounded_secret() {
    assert_eq!(piped_key(&b"dummy"[..]).unwrap().expose(), b"dummy");
    for bad in [&b""[..], &b"a\nb"[..], &[b'x'; 4096][..]] {
        assert!(piped_key(bad).is_err());
    }
}
