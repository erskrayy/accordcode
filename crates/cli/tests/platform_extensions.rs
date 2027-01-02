use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    process::{Child, Command, Stdio},
    time::Duration,
};

struct ServerGuard(Child);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let pid = self.0.id().to_string();
        let _ = Command::new("kill").args(["-TERM", &pid]).status();
        for _ in 0..50 {
            if let Ok(Some(_)) = self.0.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn request(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let body = body.unwrap_or("");
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(token) = token {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    head.push_str("Content-Type: application/json\r\n\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map_or("", |(_, body)| body)
        .to_owned();
    (status, body)
}

use serde_json::{Value, json};

#[test]
fn desktop_extensions_and_usage_are_real_and_admin_only() {
    let tmp = tempfile::tempdir().unwrap();
    let storage = tmp.path().join("storage");
    let work = tmp.path().join("project");
    let home = tmp.path().join("home");
    for path in [&work, &home, &storage] {
        std::fs::create_dir(path).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::create_dir_all(work.join("package/commands")).unwrap();
    std::fs::write(work.join("package/commands/review.md"), "Review only").unwrap();
    std::fs::write(work.join("package/executable.sh"), "never execute").unwrap();
    std::fs::write(storage.join("config.json"),json!({
        "permissions":{"deny":["bash"]},
        "hooks":[{"event":"pre_tool","matcher":"bash","command":"PRIVATE-hook-secret","timeout_ms":30000}]
    }).to_string()).unwrap();
    let token = "extension-test-token-1234567890";
    let mut server = Command::new(env!("CARGO_BIN_EXE_accordcode"))
        .env("HOME", &home)
        .args([
            "serve",
            "--storage",
            storage.to_str().unwrap(),
            "--cwd",
            work.to_str().unwrap(),
            "--port",
            "0",
            "--token",
            token,
            "--sandbox",
            "workspace-write",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let stdout = server.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let url = lines.next().unwrap().unwrap();
    let _guard = ServerGuard(server);
    let port: u16 = url.rsplit(':').next().unwrap().parse().unwrap();
    let ext = "/api/v1/desktop/extensions";
    let plugin = "/api/v1/desktop/extensions/plugins";
    let hooks = "/api/v1/desktop/extensions/hooks";
    let agent = "/api/v1/desktop/extensions/agent";
    let usage = "/api/v1/desktop/usage";
    let call = |method, path, body: Option<Value>| {
        let (status, body) = request(
            port,
            method,
            path,
            Some(token),
            body.as_ref().map(Value::to_string).as_deref(),
        );
        assert_eq!(status, 200, "{method} {path}: {body}");
        serde_json::from_str::<Value>(&body).unwrap()
    };
    assert_eq!(request(port, "GET", ext, None, None).0, 401);
    assert_eq!(request(port, "GET", usage, None, None).0, 401);
    let initial = call("GET", ext, None);
    assert_eq!(initial["plugins"], json!([]));
    assert_eq!(initial["hooks"][0]["matcher"], "bash");
    assert!(!initial.to_string().contains("PRIVATE-hook-secret"));
    let install = call(
        "POST",
        plugin,
        Some(json!({"action":"install","name":"demo","source":"package"})),
    );
    assert_eq!(install["extensions"]["plugins"][0]["enabled"], false);
    assert!(!home.join(".accordcode/plugins/demo/executable.sh").exists());
    let enable = call(
        "POST",
        plugin,
        Some(json!({"action":"enable","name":"demo"})),
    );
    assert_eq!(enable["extensions"]["plugins"][0]["enabled"], true);
    assert!(
        enable["extensions"]["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "/demo:review")
    );
    let settings = call(
        "PUT",
        agent,
        Some(json!({"reasoning_effort":"high","context_window":64000})),
    );
    assert_eq!(settings["agent"]["reasoning_effort"], "high");
    assert_eq!(settings["agent"]["context_window"], 64000);
    let config: Value =
        serde_json::from_str(&std::fs::read_to_string(storage.join("config.json")).unwrap())
            .unwrap();
    assert_eq!(config["permissions"]["deny"], json!(["bash"]));
    let bad = json!({"action":"remove","index":1,"confirm":true,"revision":"stale"});
    assert_eq!(
        request(port, "POST", hooks, Some(token), Some(&bad.to_string())).0,
        400
    );
    let removed = call(
        "POST",
        hooks,
        Some(
            json!({"action":"remove","index":1,"confirm":true,"revision":settings["hooks_revision"]}),
        ),
    );
    assert_eq!(removed["hooks"], json!([]));
    let record = json!({"type":"session_start","data":{"cwd":work,"connection_id":"fixture","model":"offline","timestamp":1}});
    let metric = json!({"type":"usage_record","data":{"turn":1,"metrics":{
        "ttft_ms":2,"decode_ms":20,"input_tokens":12,"output_tokens":7,"cached_input_tokens":4,
        "cache_write_tokens":3,"tps":10.0,"model":"fixture-model","role":"assistant",
        "cost_usd":0.03,"estimated":false
    }}});
    std::fs::write(
        storage.join("sessions/fixture.jsonl"),
        format!("{record}\n{metric}\n"),
    )
    .unwrap();
    call(
        "PATCH",
        "/api/v1/sessions/fixture",
        Some(json!({"archived":true})),
    );
    let counts = call("GET", usage, None);
    assert_eq!(counts["sessions"], 1);
    assert_eq!(counts["requests"], 1);
    assert_eq!(counts["input_tokens"], 12);
    assert_eq!(counts["output_tokens"], 7);
    assert_eq!(counts["cached_input_tokens"], Value::Null);
    assert_eq!(counts["cache_write_tokens"], Value::Null);
    assert_eq!(counts["reported_cached_input_tokens"], 4);
    assert_eq!(counts["reported_cache_write_tokens"], 3);
    assert_eq!(counts["known_cost_usd"], Value::Null);
    assert_eq!(counts["calculated_cost_usd"], Value::Null);
    assert_eq!(counts["reported_requests"], 1);
    assert_eq!(counts["unreported_requests"], 0);
    assert_eq!(counts["local_input_bytes"], Value::Null);
    assert_eq!(counts["local_output_chars"], Value::Null);

    let (_, body) = request(
        port,
        "POST",
        "/api/v1/devices/pairing",
        Some(token),
        Some("{}"),
    );
    let pair: Value = serde_json::from_str(&body).unwrap();
    let body = json!({"name":"fixture","code":pair["code"]});
    let (_, body) = request(
        port,
        "POST",
        "/api/v1/devices/pair",
        None,
        Some(&body.to_string()),
    );
    let device: Value = serde_json::from_str(&body).unwrap();
    let device_token = device["token"].as_str().unwrap();
    call(
        "POST",
        &format!(
            "/api/v1/devices/{}/approve",
            device["device_id"].as_str().unwrap()
        ),
        Some(json!({"allow_files":false})),
    );
    for (method, path) in [
        ("GET", ext),
        ("GET", usage),
        ("POST", plugin),
        ("POST", hooks),
        ("PUT", agent),
    ] {
        assert_eq!(
            request(port, method, path, Some(device_token), Some("{}")).0,
            403
        );
    }
}

#[test]
fn desktop_extension_mutations_are_disabled_in_read_only_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let storage = tmp.path().join("storage");
    let work = tmp.path().join("work");
    let home = tmp.path().join("home");
    std::fs::create_dir(&work).unwrap();
    std::fs::create_dir(&home).unwrap();
    let token = "extension-readonly-fixture-123456789";
    let mut server = Command::new(env!("CARGO_BIN_EXE_accordcode"))
        .env("HOME", &home)
        .args([
            "serve",
            "--storage",
            storage.to_str().unwrap(),
            "--cwd",
            work.to_str().unwrap(),
            "--port",
            "0",
            "--token",
            token,
            "--sandbox",
            "read-only",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let line = BufReader::new(server.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    let _guard = ServerGuard(server);
    let port: u16 = line.rsplit(':').next().unwrap().parse().unwrap();
    let (status, body) = request(port, "GET", "/api/v1/desktop/extensions", Some(token), None);
    assert_eq!(status, 200);
    let snapshot: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(snapshot["agent"]["read_only"], true);
    for (method, path, body) in [
        (
            "POST",
            "/api/v1/desktop/extensions/plugins",
            json!({"action":"install","name":"test","source":"package"}),
        ),
        (
            "PUT",
            "/api/v1/desktop/extensions/agent",
            json!({"reasoning_effort":"high"}),
        ),
        (
            "POST",
            "/api/v1/desktop/extensions/hooks",
            json!({"action":"remove","index":1,"confirm":true,"revision":snapshot["hooks_revision"]}),
        ),
    ] {
        let (status, error) = request(port, method, path, Some(token), Some(&body.to_string()));
        assert_eq!(status, 400, "{error}");
        assert!(error.contains("Read-only workspace"), "{error}");
    }
    assert!(!storage.join("config.json").exists());
    assert!(!home.join(".accordcode/plugins").exists());
}
