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
    request_with_headers(port, method, path, token, body, &[])
}

fn request_with_headers(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
    extra: &[(&str, &str)],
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
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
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

#[test]
fn server_health_auth_web_devices_and_limits() {
    let temp = tempfile::tempdir().unwrap();
    let storage = temp.path().join("storage");
    let work = temp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let token = "integration-test-token-1234567890";
    let mut server = Command::new(env!("CARGO_BIN_EXE_accordcode"))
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
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = server.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let url_line = loop {
        let line = lines.next().unwrap().unwrap();
        if let Some(url) = line.strip_prefix("ACCORDCODE_SERVER_URL=") {
            break url.to_owned();
        }
    };
    let guard = ServerGuard(server);
    assert!(url_line.starts_with("http://127.0.0.1:"));
    let port: u16 = url_line.rsplit(':').next().unwrap().parse().unwrap();

    let (status, body) = request(port, "GET", "/api/v1/health", None, None);
    assert_eq!(status, 200);
    assert!(body.contains("\"status\":\"ok\""), "{body}");
    let (status, body) = request(port, "GET", "/api/v1/version", None, None);
    assert_eq!(status, 200);
    assert!(body.contains("\"api_version\":\"v1\""), "{body}");
    let (status, body) = request(port, "GET", "/api/v1/openapi.json", None, None);
    assert_eq!(status, 200);
    assert!(body.contains("\"openapi\":\"3.1.0\""), "{body}");
    let (status, body) = request(port, "GET", "/", None, None);
    assert_eq!(status, 200);
    assert!(body.contains("AccordCode"), "{body}");
    let (status, _) = request(port, "GET", "/api/v1/models", None, None);
    assert_eq!(status, 401);
    // Ordinary desktop does not expose the guest harness feature.
    assert_eq!(request(port, "GET", "/api/v1/harnesses", None, None).0, 401);
    assert_eq!(
        request(port, "GET", "/api/v1/harnesses", Some(token), None).0,
        404
    );
    let prefs = "/api/v1/desktop/preferences";
    assert_eq!(request(port, "GET", prefs, None, None).0, 401);
    let (status, body) = request(port, "GET", prefs, Some(token), None);
    assert_eq!(status, 200, "{body}");
    let mut data = serde_json::from_str::<serde_json::Value>(&body).unwrap()["preferences"].clone();
    assert_eq!(data["font_size"], 14);
    data["font_size"] = 17.into();
    assert_eq!(
        request(port, "PUT", prefs, Some(token), Some(&data.to_string())).0,
        200
    );
    data["default_mode"] = "auto".into();
    assert_eq!(
        request(port, "PUT", prefs, Some(token), Some(&data.to_string())).0,
        400
    );
    let (_, body) = request(port, "GET", prefs, Some(token), None);
    assert!(body.contains(r#""font_size":17"#));
    let mut appearance =
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["preferences"].clone();
    appearance["theme"] = "system".into();
    appearance["transcript_width"] = "wide".into();
    appearance["interface_font"] = "serif".into();
    appearance["code_font"] = "jetbrains".into();
    appearance["code_font_size"] = 18.into();
    appearance["reduced_motion"] = true.into();
    appearance["high_contrast"] = true.into();
    appearance["scroll_on_send"] = false.into();
    assert_eq!(
        request(
            port,
            "PUT",
            prefs,
            Some(token),
            Some(&appearance.to_string())
        )
        .0,
        200
    );
    for theme in ["glass", "midnight", "oled", "dark", "system"] {
        appearance["theme"] = theme.into();
        let (status, body) = request(
            port,
            "PUT",
            prefs,
            Some(token),
            Some(&appearance.to_string()),
        );
        assert_eq!(status, 200, "{body}");
        let stored: serde_json::Value =
            serde_json::from_str(&request(port, "GET", prefs, Some(token), None).1).unwrap();
        assert_eq!(stored["preferences"]["theme"], theme);
    }
    appearance["theme"] = "invalid-theme".into();
    assert_eq!(
        request(
            port,
            "PUT",
            prefs,
            Some(token),
            Some(&appearance.to_string())
        )
        .0,
        400
    );
    appearance["theme"] = "system".into();
    appearance["code_font_size"] = 99.into();
    assert_eq!(
        request(
            port,
            "PUT",
            prefs,
            Some(token),
            Some(&appearance.to_string())
        )
        .0,
        400
    );
    let workspace = "/api/v1/desktop/workspace";
    assert_eq!(request(port, "GET", workspace, None, None).0, 401);
    let (status, workspace_info) = request(port, "GET", workspace, Some(token), None);
    assert_eq!(status, 200, "{workspace_info}");
    let info: serde_json::Value = serde_json::from_str(&workspace_info).unwrap();
    assert_eq!(info["trusted"], false);
    assert_eq!(
        request(
            port,
            "POST",
            workspace,
            Some(token),
            Some(r#"{"trust":true,"path":"/"}"#)
        )
        .0,
        400
    );
    let (status, trusted) = request(
        port,
        "POST",
        workspace,
        Some(token),
        Some(r#"{"trust":true}"#),
    );
    assert_eq!(status, 200, "{trusted}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&trusted).unwrap()["trusted"],
        true
    );

    let (status, body) = request(port, "GET", "/api/v1/models", Some(token), None);
    assert_eq!(status, 200);
    assert!(body.contains("\"connections\":[]"), "{body}");
    let (status, body) = request(port, "GET", "/api/v1/sessions", Some(token), None);
    assert_eq!(status, 200);
    assert!(body.contains("\"sessions\":[]"), "{body}");

    let mcp = "/api/v1/desktop/mcp";
    assert_eq!(request(port, "GET", mcp, None, None).0, 401);
    let (status, body) = request(port, "GET", mcp, Some(token), None);
    assert_eq!(status, 200, "{body}");
    assert!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["servers"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let doc = r#"{"servers":[{"id":"fixture","command":"/usr/bin/python3","args":["--version"],"enabled":false}]}"#;
    assert_eq!(request(port, "PUT", mcp, Some(token), Some(doc)).0, 200);
    assert_eq!(
        request(
            port,
            "PUT",
            mcp,
            Some(token),
            Some(r#"{"servers":[{"id":"fixture","command":"python3","args":[],"enabled":true}]}"#)
        )
        .0,
        400
    );
    assert_eq!(request(port,"PUT",mcp,Some(token),Some(r#"{"servers":[{"id":"fixture","command":"/usr/bin/python3","env":{"TOKEN":"dummy"}}]}"#)).0,400);
    let (_, body) = request(port, "GET", mcp, Some(token), None);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["servers"][0]["enabled"],
        false
    );
    assert_eq!(
        request(
            port,
            "POST",
            &format!("{mcp}/test"),
            Some(token),
            Some(r#"{"id":"not-configured"}"#)
        )
        .0,
        400
    );
    // A rejected title must not leave behind an empty session.
    let (status, body) = request(
        port,
        "POST",
        "/api/v1/sessions",
        Some(token),
        Some(r#"{"name":"  "}"#),
    );
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("Session name"), "{body}");
    assert_eq!(
        std::fs::read_dir(storage.join("sessions")).unwrap().count(),
        0
    );

    // A stored transcript is enough for library operations: no provider or API key.
    let id = "library-test";
    let path = format!("/api/v1/sessions/{id}");
    let transcript = serde_json::json!({"type":"session_start","data":{
        "cwd":work.to_string_lossy(), "connection_id":"fixture", "model":"offline", "timestamp":1
    }})
    .to_string();
    for name in [id, "newer-session"] {
        std::fs::write(
            storage.join("sessions").join(format!("{name}.jsonl")),
            &transcript,
        )
        .unwrap();
    }
    let patch = |body: &str| request(port, "PATCH", &path, Some(token), Some(body));
    for invalid in [
        "{}",
        r#"{"pinned":"yes"}"#,
        r#"{"name":" "}"#,
        r#"{"archived":null}"#,
        r#"{"name":123}"#,
        r#"{"name":"no change","unknown":true}"#,
    ] {
        assert_eq!(patch(invalid).0, 400, "{invalid}");
    }
    let (status, body) = patch(r#"{"name":"  Рабочая сессия  ","pinned":true}"#);
    assert_eq!(status, 200, "{body}");
    let meta = &serde_json::from_str::<serde_json::Value>(&body).unwrap()["session"];
    assert_eq!(meta["first_message"], "Рабочая сессия");
    assert_eq!(meta["name"], "Рабочая сессия");
    assert_eq!(meta["pinned"], true);
    let list = |url: &str| {
        let (status, body) = request(port, "GET", url, Some(token), None);
        assert_eq!(status, 200, "{body}");
        serde_json::from_str::<serde_json::Value>(&body).unwrap()
    };
    assert_eq!(list("/api/v1/sessions")["sessions"][0]["id"], id);
    assert_eq!(patch(r#"{"archived":true}"#).0, 200);
    assert_eq!(list(&path)["session"]["archived"], true);
    assert_eq!(
        list("/api/v1/sessions")["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        list("/api/v1/sessions?archived=true")["sessions"][0]["id"],
        id
    );
    let (status, body) = request(
        port,
        "POST",
        &format!("{path}/messages"),
        Some(token),
        Some(r#"{"text":"test","reasoning_effort":"invalid"}"#),
    );
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("Invalid reasoning_effort"), "{body}");
    assert!(
        list("/api/v1/models")["reasoning_default"]
            .as_str()
            .is_some()
    );
    let (status, body) = request(
        port,
        "POST",
        &format!("{path}/messages"),
        Some(token),
        Some(r#"{"text":"test"}"#),
    );
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("Restore"), "{body}");
    assert_eq!(
        patch(r#"{"archived":false,"name":null,"pinned":false}"#).0,
        200
    );
    let restored = list(&path);
    assert_eq!(restored["session"]["pinned"], false);
    assert_eq!(restored["session"]["archived"], false);
    assert!(restored["session"]["name"].is_null());
    assert_eq!(restored["session"]["first_message"], "");

    let other = storage.join("sessions").join("other-project.jsonl");
    let foreign = transcript.replace(&*work.to_string_lossy(), "/fixture/another-project");
    std::fs::write(&other, &foreign).unwrap();
    assert_eq!(
        list("/api/v1/sessions")["sessions"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        list("/api/v1/sessions?workspace=current")["sessions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let (status, body) = request(
        port,
        "POST",
        "/api/v1/sessions/other-project/messages",
        Some(token),
        Some(r#"{"text":"test","model":"do-not-change"}"#),
    );
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("original workspace"), "{body}");
    assert_eq!(std::fs::read_to_string(&other).unwrap(), foreign);

    // Oversized request bodies are rejected.
    let big = format!("{{\"name\":\"{}\"}}", "x".repeat(1024 * 1024 + 100));
    let (status, _) = request(port, "POST", "/api/v1/sessions", Some(token), Some(&big));
    assert_eq!(status, 413);

    // Device pairing, pending access and approval.
    let (status, body) = request(
        port,
        "POST",
        "/api/v1/devices/pairing",
        Some(token),
        Some("{}"),
    );
    assert_eq!(status, 201, "{body}");
    let pairing: serde_json::Value = serde_json::from_str(&body).unwrap();
    let code = pairing["code"].as_str().unwrap();
    let (status, body) = request(
        port,
        "POST",
        "/api/v1/devices/pair",
        None,
        Some(&format!("{{\"name\":\"test device\",\"code\":\"{code}\"}}")),
    );
    assert_eq!(status, 201, "{body}");
    let paired: serde_json::Value = serde_json::from_str(&body).unwrap();
    let device_id = paired["device_id"].as_str().unwrap();
    let device_token = paired["token"].as_str().unwrap();
    let (status, body) = request(port, "GET", "/api/v1/devices/me", Some(device_token), None);
    assert_eq!(status, 200);
    assert!(body.contains("\"status\":\"pending\""), "{body}");
    let (status, _) = request(port, "GET", "/api/v1/sessions", Some(device_token), None);
    assert_eq!(status, 403);
    let (status, body) = request(
        port,
        "POST",
        &format!("/api/v1/devices/{device_id}/approve"),
        Some(token),
        Some("{\"allow_files\":false}"),
    );
    assert_eq!(status, 200, "{body}");
    let (status, body) = request(port, "GET", "/api/v1/devices/me", Some(device_token), None);
    assert_eq!(status, 200);
    assert!(body.contains("\"status\":\"approved\""), "{body}");
    // Even an approved paired device cannot launch or read native harnesses.
    for (method, route, body) in [
        ("GET", "/api/v1/harnesses", None),
        (
            "POST",
            "/api/v1/harnesses/install",
            Some(r#"{"client":"codex","action":"install","confirm":true}"#),
        ),
        (
            "POST",
            "/api/v1/harnesses/terminal",
            Some(r#"{"client":"codex","action":"run","rows":24,"cols":80}"#),
        ),
        ("GET", "/api/v1/harnesses/terminal/unknown/poll", None),
        (
            "POST",
            "/api/v1/harnesses/terminal/unknown/input",
            Some(r#"{"type":"cancel"}"#),
        ),
    ] {
        assert_eq!(
            request(port, method, route, Some(device_token), body).0,
            403
        );
    }

    assert_eq!(
        request(
            port,
            "PATCH",
            &path,
            Some(device_token),
            Some(r#"{"pinned":true}"#)
        )
        .0,
        403
    );
    assert_eq!(request(port, "GET", mcp, Some(device_token), None).0, 403);
    assert_eq!(
        request(port, "PUT", mcp, Some(device_token), Some(doc)).0,
        403
    );
    assert_eq!(
        request(
            port,
            "POST",
            &format!("{mcp}/test"),
            Some(device_token),
            Some(r#"{"id":"fixture"}"#)
        )
        .0,
        403
    );
    for method in ["GET", "PUT"] {
        assert_eq!(
            request(port, method, prefs, Some(device_token), None).0,
            403
        );
    }
    let (status, _) = request(
        port,
        "POST",
        "/api/v1/devices/pairing",
        Some(device_token),
        Some("{}"),
    );
    assert_eq!(status, 403);
    for (route, body) in [
        ("fork", "{}"),
        ("messages", r#"{"text":"test","mode":"council"}"#),
        ("messages", r#"{"text":"test","mode":"council-write"}"#),
    ] {
        // Existing current-workspace session still enforces admin-only operations.
        let path = format!("/api/v1/sessions/{id}/{route}");
        let (status, _) = request(port, "POST", &path, Some(device_token), Some(body));
        // The disabled feature rejects an unknown mode at parse time. When
        // enabled the same mode parses and reaches the admin-only check.
        let expected = if route == "fork" || cfg!(feature = "council") {
            403
        } else {
            400
        };
        assert_eq!(status, expected, "{route}");
        // An absent or foreign session is indistinguishable to a paired device.
        for unavailable in ["example", "other-project"] {
            let path = format!("/api/v1/sessions/{unavailable}/{route}");
            assert_eq!(
                request(port, "POST", &path, Some(device_token), Some(body)).0,
                404
            );
        }
    }
    let oauth = "/api/v1/desktop/oauth/openrouter";
    let begin = format!("{oauth}/begin");
    let finish = format!("{oauth}/finish");
    let cancel = format!("{oauth}/cancel");
    let form = r#"{"name":"OpenRouter test","model_ids":["fixture/model"]}"#;
    assert_eq!(
        request(port, "POST", &begin, Some(device_token), Some(form)).0,
        403
    );
    assert_eq!(
        request(
            port,
            "POST",
            &begin,
            Some(token),
            Some(r#"{"name":"x","model_ids":["x"],"base_url":"https://evil.invalid"}"#)
        )
        .0,
        400
    );
    let (status, response) = request(port, "POST", &begin, Some(token), Some(form));
    assert_eq!(status, 200);
    let first: serde_json::Value = serde_json::from_str(&response).unwrap();
    let first_id = first["id"].as_str().unwrap();
    let url = url::Url::parse(first["url"].as_str().unwrap()).unwrap();
    assert_eq!(url.host_str(), Some("openrouter.ai"));
    assert!(!response.contains("code_verifier"));
    let (status, response) = request(port, "POST", &begin, Some(token), Some(form));
    assert_eq!(status, 200);
    let second: serde_json::Value = serde_json::from_str(&response).unwrap();
    let current_id = second["id"].as_str().unwrap();
    assert_ne!(first_id, current_id);
    let fake =
        |id: &str| serde_json::json!({"id":id,"code":"https://invalid.example/code"}).to_string();
    assert_eq!(
        request(port, "POST", &finish, Some(token), Some(&fake(first_id))).0,
        400
    );
    assert_eq!(
        request(port, "POST", &finish, Some(token), Some(&fake(current_id))).0,
        400
    );
    assert_eq!(
        request(port, "POST", &finish, Some(token), Some(&fake(current_id))).0,
        400
    );
    let (_, response) = request(port, "POST", &begin, Some(token), Some(form));
    let third: serde_json::Value = serde_json::from_str(&response).unwrap();
    let id = third["id"].as_str().unwrap();
    let data = serde_json::json!({"id":id}).to_string();
    assert_eq!(
        request(port, "POST", &cancel, Some(device_token), Some(&data)).0,
        403
    );
    assert_eq!(
        request(port, "POST", &cancel, Some(token), Some(&data)).0,
        200
    );
    assert_eq!(
        request(port, "POST", &finish, Some(token), Some(&fake(id))).0,
        400
    );
    let add_connection = "/api/v1/desktop/connections";
    for (method, suffix) in [
        ("GET", ""),
        ("PUT", "/fixture"),
        ("POST", "/fixture/test"),
        ("POST", "/fixture/activate"),
    ] {
        assert_eq!(
            request(
                port,
                method,
                &format!("{add_connection}{suffix}"),
                Some(device_token),
                Some("{}")
            )
            .0,
            403
        );
    }
    let (status, body) = request(port, "GET", add_connection, Some(token), None);
    assert_eq!(status, 200);
    let list: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(list["connections"].is_array());
    let missing = format!("{add_connection}/does-not-exist");
    assert_eq!(
        request(port, "PUT", &missing, Some(token), Some("{}")).0,
        400
    );
    assert_eq!(
        request(
            port,
            "POST",
            &format!("{missing}/activate"),
            Some(token),
            Some("{}")
        )
        .0,
        400
    );
    let (status, body) = request(
        port,
        "POST",
        &format!("{missing}/test"),
        Some(token),
        Some("{}"),
    );
    assert_eq!(status, 200);
    let result: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(result["ok"], false);
    assert!(result["code"].is_string());

    let valid_form = r#"{"name":"fixture","base_url":"https://example.invalid/v1","protocol":"open_ai_chat_completions","model_ids":["model"],"api_key":"fixture-not-a-real-key"}"#;
    assert_eq!(
        request(
            port,
            "POST",
            add_connection,
            Some(device_token),
            Some(valid_form)
        )
        .0,
        403
    );
    for invalid in [
        "{}",
        r#"{"name":"fixture","base_url":"https://example.invalid/v1","protocol":"open_ai_chat_completions","model_ids":["model"],"api_key":""}"#,
        r#"{"name":"fixture","base_url":"https://example.invalid/v1","protocol":"invalid","model_ids":["model"],"api_key":"fixture-not-a-real-key"}"#,
    ] {
        let (status, body) = request(port, "POST", add_connection, Some(token), Some(invalid));
        assert_eq!(status, 400);
        assert!(!body.contains("fixture-not-a-real-key"));
    }
    // Actual native preview route: fabricated credentials and provider only.
    let discover = "/api/v1/desktop/connections/discover";
    let upstream = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/tenant/v1", upstream.local_addr().unwrap());
    let preview=serde_json::json!({"name":"fixture","base_url":base,"protocol":"open_ai_chat_completions","api_key":"draft-fixture-key"}).to_string();
    let native = [("X-AccordCode-Native", "model-discovery")];
    assert_eq!(
        request_with_headers(port, "POST", discover, None, Some(&preview), &native).0,
        401
    );
    assert_eq!(
        request_with_headers(
            port,
            "POST",
            discover,
            Some(device_token),
            Some(&preview),
            &native
        )
        .0,
        403
    );
    assert_eq!(
        request(port, "POST", discover, Some(token), Some(&preview)).0,
        403
    );
    for header in ["Origin", "Referer", "Sec-Fetch-Site"] {
        assert_eq!(
            request_with_headers(
                port,
                "POST",
                discover,
                Some(token),
                Some(&preview),
                &[native[0], (header, "https://evil.invalid")]
            )
            .0,
            403
        );
    }
    let fixture = std::thread::spawn(move || {
        for (status, body) in [
            (
                "200 OK",
                r#"{"data":[{"id":"model-a","display_name":"Model A"},{"id":"draft-fixture-key"},{"id":"model-b","display_name":"draft-fixture-key"}]}"#,
            ),
            ("404 Not Found", r#"{"error":"missing"}"#),
            ("429 Too Many Requests", r#"{"error":"draft-fixture-key"}"#),
            ("302 Found", r#"{}"#),
        ] {
            let (mut stream, _) = upstream.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut raw = Vec::new();
            while !raw.ends_with(b"\r\n\r\n") {
                let mut byte = [0u8; 1];
                stream.read_exact(&mut byte).unwrap();
                raw.push(byte[0]);
                assert!(raw.len() < 8192);
            }
            let request = String::from_utf8(raw).unwrap();
            assert!(
                request.starts_with("GET /tenant/v1/models HTTP/1.1\r\n"),
                "{request}"
            );
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("authorization: bearer draft-fixture-key\r\n")
            );
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nLocation: /v1/models\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
        upstream.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            upstream.accept().is_err(),
            "unexpected fallback or redirect probe"
        );
    });
    let (status, body) =
        request_with_headers(port, "POST", discover, Some(token), Some(&preview), &native);
    assert_eq!(status, 200, "{body}");
    let result: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        result,
        serde_json::json!({"ok":true,"models":[{"id":"model-a","display_name":"Model A"},{"id":"model-b","display_name":null}]})
    );
    for code in ["models_unsupported", "rate_limited", "provider_error"] {
        let (status, body) =
            request_with_headers(port, "POST", discover, Some(token), Some(&preview), &native);
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"ok":false,"code":code})
        );
        assert!(!body.contains("draft-fixture-key"));
    }
    fixture.join().unwrap();
    let (_, body) = request(port, "GET", add_connection, Some(token), None);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["connections"],
        list["connections"]
    );
    let retired = format!("{add_connection}/fixture/user-agent");
    assert_eq!(
        request(
            port,
            "POST",
            &retired,
            Some(token),
            Some(r#"{"user_agent":"codex"}"#)
        )
        .0,
        404
    );
    let (status, _) = request(port, "GET", "/api/v1/unknown", Some(token), None);
    assert_eq!(status, 404);
    drop(guard);

    // Non-loopback bind addresses are rejected.
    let output = Command::new(env!("CARGO_BIN_EXE_accordcode"))
        .args([
            "serve",
            "--host",
            "0.0.0.0",
            "--storage",
            storage.to_str().unwrap(),
            "--cwd",
            work.to_str().unwrap(),
            "--token",
            token,
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("loopback"));
}
