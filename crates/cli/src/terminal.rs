use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use accordcode_claude_bridge::CouncilUi;
use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, Cancellation, ConnectionProfile, ConnectionStore, ContentBlock, Message,
    MessageRole, ModelRef, ModelTransport, NormalizedRequest, RequestLimits, Result, StreamEvent,
};
use accordcode_gateway::HttpModelTransport;

use crate::{connections, terminal_council};

const HELP: &str = "\
/connections [list|add|edit|rekey|delete|activate|model|check]  Manage API connections
/council help                                             Council commands
/reset                                                    Clear chat history
/exit                                                     Exit AccordCode";

const MAX_MESSAGE_BYTES: usize = 32 * 1024;
const MAX_TURNS: usize = 12;

pub fn default_storage() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("ACCORDCODE_STORAGE").filter(|value| !value.is_empty()) {
        return Ok(path.into());
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or_else(|| AccordError::invalid("Set ACCORDCODE_STORAGE to a private directory"))?;
    Ok(base.join("accordcode/connections"))
}

pub async fn run(storage: &Path) -> Result<()> {
    let store = Arc::new(connections::Store::open(
        storage,
        SecretToolStore::default(),
    )?);
    let mut council = CouncilUi::new(Arc::clone(&store), storage)?;
    let transport = HttpModelTransport::new(Arc::clone(&store))?;
    let mut history = Vec::new();
    let mut previous_profile = None;

    println!("AccordCode\n{HELP}");
    if store.list()?.is_empty() {
        println!("Add an API connection with /connections add.");
    } else if store.selected_connection()?.is_none() {
        println!("Pick a connection with /connections list and /connections activate <id>.");
    }

    while let Some(line) = read_line().await? {
        let input = line.trim();
        let (command, args) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
        let result = match command {
            "" => continue,
            "/exit" | "/quit" => break,
            "/help" => {
                println!("{HELP}");
                continue;
            }
            "/reset" => {
                history.clear();
                println!("Chat history cleared.");
                continue;
            }
            "/connections" => {
                let arguments: Vec<_> = args.split_whitespace().collect();
                connections::operate(&store, &arguments).await
            }
            "/council" => terminal_council::command(&mut council, &store, args.trim()),
            command if command.starts_with('/') => {
                Err(AccordError::invalid("Unknown command. Use /help."))
            }
            _ => {
                chat(
                    &store,
                    &transport,
                    &mut previous_profile,
                    &mut history,
                    input,
                )
                .await
            }
        };
        if let Err(error) = result {
            eprintln!("{}", clean_text(&error.message));
        }
    }
    Ok(())
}

async fn read_line() -> Result<Option<String>> {
    tokio::task::spawn_blocking(|| {
        print!("accordcode> ");
        io::stdout().flush().map_err(io_failure)?;
        let mut line = String::new();
        let bytes = io::stdin().read_line(&mut line).map_err(io_failure)?;
        Ok((bytes != 0).then_some(line))
    })
    .await
    .map_err(|_| AccordError::invalid("Terminal input stopped"))?
}

async fn chat(
    store: &connections::Store,
    transport: &HttpModelTransport<SecretToolStore>,
    previous_profile: &mut Option<ConnectionProfile>,
    history: &mut Vec<Message>,
    input: &str,
) -> Result<()> {
    if input.len() > MAX_MESSAGE_BYTES {
        return Err(AccordError::invalid("Chat message exceeds 32 KiB"));
    }
    let id = store.selected_connection()?.ok_or_else(|| {
        AccordError::invalid("Select a connection with /connections activate <id>.")
    })?;
    let profile = store
        .get(&id)?
        .ok_or_else(|| AccordError::invalid("The selected connection no longer exists"))?;
    if previous_profile.as_ref() != Some(&profile) {
        history.clear();
        println!("{} · {}", profile.name, clean_text(&profile.model_ids[0]));
        *previous_profile = Some(profile.clone());
    }
    let result = exchange(
        transport,
        &profile,
        history.clone(),
        input,
        Cancellation::default(),
        None,
        &mut |text| {
            let mut output = io::stdout().lock();
            write!(output, "{}", clean_text(text)).map_err(io_failure)?;
            output.flush().map_err(io_failure)
        },
    )
    .await;
    println!();
    *history = result?;
    Ok(())
}

pub(crate) async fn exchange(
    transport: &HttpModelTransport<SecretToolStore>,
    profile: &ConnectionProfile,
    history: Vec<Message>,
    input: &str,
    cancellation: Cancellation,
    system: Option<String>,
    emit: &mut (dyn FnMut(&str) -> Result<()> + Send),
) -> Result<Vec<Message>> {
    if input.len() > MAX_MESSAGE_BYTES {
        return Err(AccordError::invalid("Chat message exceeds 32 KiB"));
    }
    let model_id = profile
        .model_ids
        .first()
        .cloned()
        .ok_or_else(|| AccordError::invalid("The selected connection has no models"))?;
    let mut request = NormalizedRequest {
        model: ModelRef {
            connection_id: profile.id.clone(),
            model_id,
        },
        system,
        messages: history,
        tools: Vec::new(),
        limits: RequestLimits {
            max_output_tokens: 2048,
            timeout_ms: 120_000,
        },
    };
    request
        .messages
        .push(message(MessageRole::User, input.to_owned()));

    let mut answer = String::new();
    transport
        .stream(&request, cancellation, &mut |event| {
            if let StreamEvent::TextDelta { text, .. } = event {
                if answer.len() + text.len() > MAX_MESSAGE_BYTES {
                    return Err(AccordError::invalid("Chat response exceeds 32 KiB"));
                }
                answer.push_str(&text);
                emit(&text)?;
            }
            Ok(())
        })
        .await?;
    if answer.is_empty() {
        return Err(AccordError::invalid("The model returned no text"));
    }
    request
        .messages
        .push(message(MessageRole::Assistant, answer));
    let remove = request.messages.len().saturating_sub(MAX_TURNS * 2);
    request.messages.drain(..remove);
    Ok(request.messages)
}

fn message(role: MessageRole, text: String) -> Message {
    Message {
        role,
        content: vec![ContentBlock::Text { text }],
    }
}

pub(crate) fn clean_text(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
}

fn io_failure(_: io::Error) -> AccordError {
    AccordError::invalid("Terminal I/O failed")
}
