//! Remote control client for a user-operated AccordCode server.
//!
//! Device access is explicitly authorized with a one-time pairing code and
//! an administrator approval. File access is a separate consent flag.
//! Streaming uses SSE with Last-Event-ID/since reconnection.

use std::{fs, os::unix::fs::OpenOptionsExt, path::PathBuf, time::Duration};

use accordcode_domain::{AccordError, Result};
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::{Host, Url};

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DeviceToken {
    url: String,
    token: String,
    #[serde(default)]
    device_id: Option<String>,
}

struct RemoteOptions {
    url: String,
    token: Option<String>,
    token_file: Option<PathBuf>,
    allow_files: bool,
    approve_tools: bool,
    mode: String,
    name: Option<String>,
    model: Option<String>,
    since: Option<u64>,
    json: bool,
    no_reconnect: bool,
    positionals: Vec<String>,
}

fn validate_base(raw: &str) -> Result<String> {
    let invalid =
        || AccordError::invalid("Remote URL must use HTTPS or loopback HTTP without credentials");
    let url = Url::parse(raw).map_err(|_| invalid())?;
    let loopback = match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    };
    if !url.has_host()
        || !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    Ok(raw.trim_end_matches('/').to_owned())
}

fn parse_options(args: &[String]) -> Result<Option<RemoteOptions>> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{}", usage());
        return Ok(None);
    }
    let mut url = None;
    let mut options = RemoteOptions {
        url: String::new(),
        token: None,
        token_file: None,
        allow_files: false,
        approve_tools: false,
        mode: "write".to_owned(),
        name: None,
        model: None,
        since: None,
        json: false,
        no_reconnect: false,
        positionals: Vec::new(),
    };
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        let (key, inline) = match arg.split_once('=') {
            Some((key, value)) => (key, Some(value.to_owned())),
            None => (arg, None),
        };
        let mut index_ref = index;
        let mut value = || -> Result<String> {
            if let Some(value) = inline.clone() {
                return Ok(value);
            }
            index_ref += 1;
            args.get(index_ref)
                .cloned()
                .ok_or_else(|| AccordError::invalid(format!("{key} requires a value")))
        };
        match key {
            "--token" => options.token = Some(value()?),
            "--token-file" => options.token_file = Some(PathBuf::from(value()?)),
            "--allow-files" => options.allow_files = true,
            "--approve-tools" => options.approve_tools = true,
            "--mode" => {
                options.mode = value()?;
                if !matches!(options.mode.as_str(), "plan" | "write" | "auto") {
                    return Err(AccordError::invalid("--mode expects plan, write or auto"));
                }
            }
            "--name" => options.name = Some(value()?),
            "--model" => options.model = Some(value()?),
            "--since" => {
                options.since = Some(
                    value()?
                        .parse::<u64>()
                        .map_err(|_| AccordError::invalid("--since expects a number"))?,
                );
            }
            "--json" => options.json = true,
            "--no-reconnect" => options.no_reconnect = true,
            "--" => {
                options
                    .positionals
                    .extend(args[index + 1..].iter().cloned());
                break;
            }
            other if other.starts_with('-') => {
                return Err(AccordError::invalid(format!(
                    "Unknown remote option: {other}. Use --help"
                )));
            }
            other => {
                if url.is_none() {
                    url = Some(other.to_owned());
                } else {
                    options.positionals.push(other.to_owned());
                }
            }
        }
        index = index_ref + 1;
    }
    let url = url.ok_or_else(|| AccordError::invalid("Expected server URL. Use --help"))?;
    options.url = validate_base(&url)?;
    Ok(Some(options))
}

impl RemoteOptions {
    fn command(&self) -> Option<&str> {
        self.positionals.first().map(String::as_str)
    }

    fn load_token(&self, allow_pair: bool) -> Result<String> {
        if let Some(token) = &self.token {
            return Ok(token.clone());
        }
        if let Some(path) = &self.token_file {
            if let Ok(bytes) = fs::read(path) {
                let stored: DeviceToken = serde_json::from_slice(&bytes)
                    .map_err(|_| AccordError::invalid("Invalid remote token file"))?;
                if stored.url.trim_end_matches('/') != self.url {
                    return Err(AccordError::invalid(
                        "Remote token file belongs to a different server URL",
                    ));
                }
                return Ok(stored.token);
            }
            if !allow_pair {
                return Err(AccordError::invalid("Remote token file does not exist"));
            }
        }
        Err(AccordError::invalid(
            "Pass --token TOKEN or --token-file PATH for this device",
        ))
    }
}

fn write_token_file(path: &PathBuf, stored: &DeviceToken) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|_| AccordError::invalid("Cannot create token file directory"))?;
    }
    let bytes = serde_json::to_vec_pretty(stored)
        .map_err(|_| AccordError::invalid("Cannot serialize remote token"))?;
    let temporary = path.with_extension(format!("tmp-{}", super::runner::random_hex()));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        use std::io::Write;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
        return Err(AccordError::invalid("Cannot save remote token file"));
    }
    Ok(())
}

fn http_client() -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| AccordError::invalid("Cannot create HTTP client"))
}

async fn request_json(
    client: &Client,
    method: Method,
    url: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Result<Value> {
    let mut request = client.request(method, url);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request
        .send()
        .await
        .map_err(|error| AccordError::invalid(format!("Remote request failed: {error}")))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|_| AccordError::invalid("Cannot read remote response"))?;
    let value: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        json!({
            "error": {"kind": "invalid_response", "message": String::from_utf8_lossy(&bytes)}
        })
    });
    if !status.is_success() {
        let message = value["error"]["message"]
            .as_str()
            .unwrap_or("Remote request failed");
        let kind = value["error"]["kind"].as_str().unwrap_or("error");
        return Err(AccordError {
            kind: match (status, kind) {
                (StatusCode::NOT_FOUND, _) => accordcode_domain::ErrorKind::NotFound,
                (StatusCode::UNSUPPORTED_MEDIA_TYPE, _) => {
                    accordcode_domain::ErrorKind::Unsupported
                }
                (StatusCode::CONFLICT, _) => accordcode_domain::ErrorKind::Cancelled,
                (StatusCode::BAD_GATEWAY, _) => accordcode_domain::ErrorKind::Transport,
                _ => accordcode_domain::ErrorKind::InvalidInput,
            },
            message: format!("HTTP {}: {message}", status.as_u16()),
        });
    }
    Ok(value)
}

struct SseEvent {
    id: u64,
    event: String,
    data: Value,
}

async fn read_sse_once(
    client: &Client,
    url: &str,
    token: &str,
    since: u64,
    mut on_event: impl FnMut(SseEvent) -> Result<bool>,
) -> Result<bool> {
    let request = client
        .get(url)
        .bearer_auth(token)
        .header("accept", "text/event-stream")
        .header("last-event-id", since.to_string());
    let mut response = request
        .send()
        .await
        .map_err(|error| AccordError::invalid(format!("SSE connect failed: {error}")))?;
    let status = response.status();
    if !status.is_success() {
        let bytes = response.bytes().await.unwrap_or_default();
        let value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let message = value["error"]["message"]
            .as_str()
            .unwrap_or("SSE request failed");
        let error = AccordError {
            kind: accordcode_domain::ErrorKind::Transport,
            message: format!("HTTP {}: {message}", status.as_u16()),
        };
        if status.is_client_error() {
            return Err(AccordError {
                kind: accordcode_domain::ErrorKind::InvalidInput,
                message: error.message,
            });
        }
        return Err(error);
    }
    let mut buffer = String::new();
    let mut current_id = 0u64;
    let mut current_event = String::new();
    let mut data_lines: Vec<String> = Vec::new();
    loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|error| AccordError {
                kind: accordcode_domain::ErrorKind::Transport,
                message: format!("SSE stream interrupted: {error}"),
            })?
            .ok_or_else(|| AccordError {
                kind: accordcode_domain::ErrorKind::Transport,
                message: "SSE stream closed".to_owned(),
            })?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(position) = buffer.find('\n') {
            let line = buffer[..position].trim_end_matches('\r').to_owned();
            buffer.drain(..=position);
            if line.is_empty() {
                if !data_lines.is_empty() {
                    let data_text = data_lines.join("\n");
                    data_lines.clear();
                    let data: Value = serde_json::from_str(&data_text)
                        .unwrap_or_else(|_| json!({"type": "message", "raw": data_text}));
                    let event = SseEvent {
                        id: current_id,
                        event: if current_event.is_empty() {
                            "message".to_owned()
                        } else {
                            current_event.clone()
                        },
                        data,
                    };
                    let stop = on_event(event)?;
                    if stop {
                        return Ok(true);
                    }
                }
                current_event.clear();
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((&line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "id" => current_id = value.parse::<u64>().unwrap_or(current_id),
                "event" => current_event = value.to_owned(),
                "data" => data_lines.push(value.to_owned()),
                _ => {}
            }
        }
    }
}

/// Streams SSE events with reconnect using the last received event id.
#[allow(clippy::too_many_arguments)]
async fn stream_events(
    client: &Client,
    base: &str,
    token: &str,
    session_id: &str,
    since: u64,
    no_reconnect: bool,
    mut on_event: impl FnMut(SseEvent) -> Result<bool>,
) -> Result<()> {
    let mut last = since;
    let mut attempts = 0u32;
    loop {
        let url = format!("{base}/api/v1/sessions/{session_id}/events?since={last}");
        let result = read_sse_once(client, &url, token, last, |event| {
            if event.id > last {
                last = event.id;
            }
            on_event(event)
        })
        .await;
        match result {
            Ok(true) => return Ok(()),
            Ok(false) => return Ok(()),
            Err(error) => {
                let fatal = matches!(error.kind, accordcode_domain::ErrorKind::InvalidInput);
                attempts += 1;
                if no_reconnect || fatal || attempts > 8 {
                    return Err(error);
                }
                tokio::time::sleep(Duration::from_millis(150 * u64::from(attempts))).await;
            }
        }
    }
}

async fn handle_permission(
    client: &Client,
    base: &str,
    token: &str,
    session_id: &str,
    event: &Value,
    approve_tools: bool,
) -> Result<()> {
    let Some(request_id) = event["request_id"].as_str() else {
        return Ok(());
    };
    let tool = event["tool"].as_str().unwrap_or("tool");
    let description = event["description"].as_str().unwrap_or_default();
    let decision = if approve_tools { "allow" } else { "deny" };
    eprintln!(
        "[permission] {tool}: {description} -> {decision}{}",
        if approve_tools {
            ""
        } else {
            " (use --approve-tools to allow)"
        }
    );
    let url = format!("{base}/api/v1/sessions/{session_id}/permissions/{request_id}");
    request_json(
        client,
        Method::POST,
        &url,
        Some(token),
        Some(&json!({"decision": decision})),
    )
    .await?;
    Ok(())
}

fn print_event(event: &SseEvent, json: bool) {
    let value = &event.data;
    let kind = value["type"].as_str().unwrap_or(event.event.as_str());
    if json {
        println!("{}", value);
        return;
    }
    match kind {
        "text_delta" => {
            print!("{}", value["text"].as_str().unwrap_or_default());
            use std::io::Write;
            let _ = std::io::stdout().flush();
        }
        "reasoning_delta" => {}
        "tool_start" => eprintln!(
            "\n⚙ {} {}",
            value["name"].as_str().unwrap_or("tool"),
            value["description"].as_str().unwrap_or_default()
        ),
        "tool_output" => eprint!(
            "{}",
            crate::terminal::clean_text(value["text"].as_str().unwrap_or_default())
        ),
        "tool_result" => eprintln!(
            "\n[{} {}]",
            value["name"].as_str().unwrap_or("tool"),
            if value["is_error"].as_bool().unwrap_or(false) {
                "error"
            } else {
                "done"
            }
        ),
        "notice" => eprintln!("\n{}", value["text"].as_str().unwrap_or_default()),
        "error" => eprintln!("\nError: {}", value["message"].as_str().unwrap_or_default()),
        "finished" => println!(),
        _ => {}
    }
}

async fn run_prompt_stream(
    options: &RemoteOptions,
    token: &str,
    client: &Client,
    session_id: &str,
    text: &str,
) -> Result<()> {
    let body = json!({
        "text": text,
        "mode": options.mode,
    });
    let url = format!("{}/api/v1/sessions/{session_id}/messages", options.url);
    let started = request_json(client, Method::POST, &url, Some(token), Some(&body)).await?;
    let prompt_id = started["prompt_id"].as_str().unwrap_or_default().to_owned();
    if options.json {
        println!("{}", started);
    }
    let mut finished = false;
    let base = options.url.clone();
    let approve = options.approve_tools;
    let json_mode = options.json;
    stream_events(
        client,
        &base,
        token,
        session_id,
        0,
        options.no_reconnect,
        |event| {
            let kind = event.data["type"].as_str().unwrap_or_default();
            let belongs = match event.data["prompt_id"].as_str() {
                Some(id) => id == prompt_id.as_str(),
                None => false,
            };
            if !belongs {
                return Ok(false);
            }
            if kind == "permission_request" {
                let client = client.clone();
                let base = base.clone();
                let token = token.to_owned();
                let session_id = session_id.to_owned();
                let data = event.data.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        if let Err(error) =
                            handle_permission(&client, &base, &token, &session_id, &data, approve)
                                .await
                        {
                            eprintln!("Permission response failed: {error}");
                        }
                    });
                }
                return Ok(false);
            }
            print_event(&event, json_mode);
            if kind == "finished" {
                finished = true;
                return Ok(true);
            }
            Ok(false)
        },
    )
    .await?;
    let _ = finished;
    Ok(())
}

async fn run_command(options: &RemoteOptions) -> Result<()> {
    let client = http_client()?;
    let command = options
        .command()
        .ok_or_else(|| AccordError::invalid("Expected remote subcommand. Use --help"))?;
    let args = &options.positionals[1..];
    match command {
        "pair" => {
            // Support: remote URL pair NAME CODE  or  pair --name NAME CODE
            let (name, code) = if args.len() >= 2 {
                (args[0].clone(), args[1].clone())
            } else {
                (
                    options.name.clone().ok_or_else(|| {
                        AccordError::invalid("pair requires a device name and code")
                    })?,
                    args.first()
                        .cloned()
                        .ok_or_else(|| AccordError::invalid("pair requires a pairing code"))?,
                )
            };
            let url = format!("{}/api/v1/devices/pair", options.url);
            let result = request_json(
                &client,
                Method::POST,
                &url,
                None,
                Some(&json!({"name": name, "code": code})),
            )
            .await?;
            let token = result["token"].as_str().unwrap_or_default().to_owned();
            let device_id = result["device_id"].as_str().map(str::to_owned);
            if let Some(path) = &options.token_file {
                write_token_file(
                    path,
                    &DeviceToken {
                        url: options.url.clone(),
                        token: token.clone(),
                        device_id: device_id.clone(),
                    },
                )?;
            }
            if options.json {
                println!("{}", result);
            } else {
                println!("Device paired (pending administrator approval)");
                if let Some(id) = &device_id {
                    println!("Device ID: {id}");
                }
                if let Some(path) = &options.token_file {
                    println!("Token saved to {}", path.display());
                } else {
                    println!("Device token: {token}");
                }
            }
            Ok(())
        }
        "status" => {
            let token = options.load_token(false)?;
            let value = request_json(
                &client,
                Method::GET,
                &format!("{}/api/v1/devices/me", options.url),
                Some(&token),
                None,
            )
            .await?;
            println!("{}", value);
            Ok(())
        }
        "pair-code" => {
            let token = options.load_token(false)?;
            let value = request_json(
                &client,
                Method::POST,
                &format!("{}/api/v1/devices/pairing", options.url),
                Some(&token),
                Some(&json!({})),
            )
            .await?;
            if options.json {
                println!("{}", value);
            } else if let Some(code) = value["code"].as_str() {
                println!("Pairing code: {code}");
                println!("Expires at: {}", value["expires_at"]);
            } else {
                println!("{value}");
            }
            Ok(())
        }
        "devices" => {
            let token = options.load_token(false)?;
            let value = request_json(
                &client,
                Method::GET,
                &format!("{}/api/v1/devices", options.url),
                Some(&token),
                None,
            )
            .await?;
            for device in value["devices"].as_array().into_iter().flatten() {
                println!(
                    "{}\t{}\t{}\tfiles={}",
                    device["id"].as_str().unwrap_or_default(),
                    device["name"].as_str().unwrap_or_default(),
                    device["status"].as_str().unwrap_or_default(),
                    device["file_access"].as_bool().unwrap_or(false)
                );
            }
            Ok(())
        }
        "approve" | "revoke" => {
            let token = options.load_token(false)?;
            let id = args
                .first()
                .ok_or_else(|| AccordError::invalid("Expected device ID"))?;
            let (method, url, body) = if command == "approve" {
                (
                    Method::POST,
                    format!("{}/api/v1/devices/{id}/approve", options.url),
                    Some(json!({"allow_files": options.allow_files})),
                )
            } else {
                (
                    Method::DELETE,
                    format!("{}/api/v1/devices/{id}", options.url),
                    None,
                )
            };
            let value = request_json(&client, method, &url, Some(&token), body.as_ref()).await?;
            println!("{value}");
            Ok(())
        }
        "new" => {
            let token = options.load_token(false)?;
            let mut body = json!({});
            if let Some(name) = &options.name {
                body["name"] = json!(name);
            }
            if let Some(model) = &options.model {
                body["model"] = json!(model);
            }
            let value = request_json(
                &client,
                Method::POST,
                &format!("{}/api/v1/sessions", options.url),
                Some(&token),
                Some(&body),
            )
            .await?;
            if options.json {
                println!("{}", value);
            } else {
                println!("{}", value["id"].as_str().unwrap_or_default());
            }
            Ok(())
        }
        "sessions" => {
            let token = options.load_token(false)?;
            let archived = args.iter().any(|arg| arg == "--archived");
            let value = request_json(
                &client,
                Method::GET,
                &format!(
                    "{}/api/v1/sessions?archived={}",
                    options.url,
                    if archived { "true" } else { "false" }
                ),
                Some(&token),
                None,
            )
            .await?;
            if options.json {
                println!("{}", value);
            } else {
                for session in value["sessions"].as_array().into_iter().flatten() {
                    println!(
                        "{}\t{}\t{}\tturns={}\t${:.4}\t{}",
                        session["id"].as_str().unwrap_or_default(),
                        session["model"].as_str().unwrap_or_default(),
                        session["cwd"].as_str().unwrap_or_default(),
                        session["turns"].as_u64().unwrap_or(0),
                        session["cost_usd"].as_f64().unwrap_or(0.0),
                        session["first_message"].as_str().unwrap_or_default(),
                    );
                }
            }
            Ok(())
        }
        "history" => {
            let token = options.load_token(false)?;
            let id = args
                .first()
                .ok_or_else(|| AccordError::invalid("Expected session ID"))?;
            let value = request_json(
                &client,
                Method::GET,
                &format!("{}/api/v1/sessions/{id}", options.url),
                Some(&token),
                None,
            )
            .await?;
            if options.json {
                println!("{}", value);
            } else {
                for message in value["messages"].as_array().into_iter().flatten() {
                    let role = message["role"].as_str().unwrap_or_default();
                    let content = message["content"].as_str().unwrap_or_default();
                    if matches!(role, "user" | "assistant" | "council" | "notice") {
                        println!("[{role}] {content}\n");
                    }
                }
            }
            Ok(())
        }
        "prompt" => {
            let token = options.load_token(false)?;
            let id = args
                .first()
                .ok_or_else(|| AccordError::invalid("Expected session ID"))?;
            let text = args[1..].join(" ");
            if text.trim().is_empty() {
                return Err(AccordError::invalid("Expected prompt text"));
            }
            run_prompt_stream(options, &token, &client, id, &text).await
        }
        "watch" => {
            let token = options.load_token(false)?;
            let id = args
                .first()
                .ok_or_else(|| AccordError::invalid("Expected session ID"))?;
            let json_mode = options.json;
            stream_events(
                &client,
                &options.url,
                &token,
                id,
                options.since.unwrap_or(0),
                options.no_reconnect,
                |event| {
                    print_event(&event, json_mode);
                    Ok(event.data["type"].as_str() == Some("finished"))
                },
            )
            .await
        }
        "cancel" => {
            let token = options.load_token(false)?;
            let id = args
                .first()
                .ok_or_else(|| AccordError::invalid("Expected session ID"))?;
            let value = request_json(
                &client,
                Method::POST,
                &format!("{}/api/v1/sessions/{id}/cancel", options.url),
                Some(&token),
                Some(&json!({})),
            )
            .await?;
            println!("{value}");
            Ok(())
        }
        "model" => {
            let token = options.load_token(false)?;
            let id = args
                .first()
                .ok_or_else(|| AccordError::invalid("Expected session ID"))?;
            let model = args
                .get(1)
                .ok_or_else(|| AccordError::invalid("Expected model ID"))?;
            let value = request_json(
                &client,
                Method::POST,
                &format!("{}/api/v1/sessions/{id}/model", options.url),
                Some(&token),
                Some(&json!({"model": model})),
            )
            .await?;
            println!("{value}");
            Ok(())
        }
        "models" => {
            let token = options.load_token(false)?;
            let value = request_json(
                &client,
                Method::GET,
                &format!("{}/api/v1/models", options.url),
                Some(&token),
                None,
            )
            .await?;
            if options.json {
                println!("{value}");
            } else {
                for connection in value["connections"].as_array().into_iter().flatten() {
                    println!(
                        "{} {} ({})",
                        connection["id"].as_str().unwrap_or_default(),
                        connection["name"].as_str().unwrap_or_default(),
                        connection["protocol"].as_str().unwrap_or_default()
                    );
                }
            }
            Ok(())
        }
        other => Err(AccordError::invalid(format!(
            "Unknown remote subcommand: {other}. Use --help"
        ))),
    }
}

pub fn usage() -> &'static str {
    "Usage: accordcode remote <url> [options] <command> [args]
Talks to a user-operated AccordCode HTTP API (HTTPS or loopback HTTP only).
Common options:
  --token TOKEN | --token-file PATH  Bearer token (device token file for remote use)
  --json                             Machine-readable output
  --no-reconnect                     Do not retry SSE streams
Device authorization:
  pair NAME CODE --token-file PATH   Pair this device (requires admin approval next)
  status                             Show this device's approval and file-access status
  pair-code                          Create one-time pairing code (admin token)
  devices | approve ID [--allow-files] | revoke ID   Manage devices (admin token)
Sessions:
  new [--name NAME] [--model MODEL]  Create a remote session
  sessions [--archived]              List sessions
  history SESSION_ID                 Show message history
  prompt SESSION_ID TEXT... [--mode plan|write|auto] [--approve-tools]
                                     Send a prompt and stream events (reconnects by SSE id)
  watch SESSION_ID [--since N]       Follow session events
  cancel SESSION_ID                  Cancel the active generation
  model SESSION_ID MODEL             Select the session model
"
}

pub async fn command(args: &[String]) -> Result<()> {
    let Some(options) = parse_options(args)? else {
        return Ok(());
    };
    run_command(&options).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn reconnect_resumes_from_last_event_id() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_clone = seen.clone();
        let server = tokio::spawn(async move {
            for connection in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buffer = vec![0u8; 4096];
                let read = stream.read(&mut buffer).await.unwrap();
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                seen_clone.lock().unwrap().push(request.clone());
                let body = if connection == 0 {
                    "id: 1\nevent: text_delta\ndata: {\"type\":\"text_delta\",\"text\":\"a\"}\n\n"
                } else {
                    assert!(request.contains("since=1"), "request: {request}");
                    "id: 2\nevent: finished\ndata: {\"type\":\"finished\",\"interrupted\":false}\n\n"
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        let client = Client::builder().build().unwrap();
        let mut events = Vec::new();
        stream_events(
            &client,
            &format!("http://{address}"),
            "dummy-token",
            "ses-test",
            0,
            false,
            |event| {
                events.push((event.id, event.data["type"].as_str().unwrap().to_owned()));
                Ok(event.data["type"].as_str() == Some("finished"))
            },
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert_eq!(
            events,
            vec![(1, "text_delta".to_owned()), (2, "finished".to_owned())]
        );
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[1].contains("last-event-id: 1") || requests[1].contains("Last-Event-ID: 1")
        );
    }

    #[test]
    fn rejects_non_loopback_http_remote_url() {
        assert!(validate_base("http://127.0.0.1:8787").is_ok());
        assert!(validate_base("https://example.com").is_ok());
        assert!(validate_base("http://example.com").is_err());
        assert!(validate_base("http://user@127.0.0.1:8787").is_err());
    }
}
