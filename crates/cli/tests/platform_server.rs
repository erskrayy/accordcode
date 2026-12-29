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
    let (status, body) = request(port, "GET", "/api/v1/models", Some(token), None);
    assert_eq!(status, 200);
    assert!(body.contains("\"connections\":[]"), "{body}");
    let (status, body) = request(port, "GET", "/api/v1/sessions", Some(token), None);
    assert_eq!(status, 200);
    assert!(body.contains("\"sessions\":[]"), "{body}");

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
        let path = format!("/api/v1/sessions/example/{route}");
        let (status, _) = request(port, "POST", &path, Some(device_token), Some(body));
        assert_eq!(status, 403, "{route}");
    }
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
