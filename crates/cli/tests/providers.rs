//! Exercise the actual one-turn CLI, with an isolated PATH and fake accounts.
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

const SECRET: &str = "sk-fixture-must-stay-private";

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["home", "project", "bin"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        for name in ["codex", "claude", "opencode"] {
            let path = dir.path().join("bin").join(name);
            fs::write(&path, include_bytes!("fixtures/native_client.py")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let python = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("python3"))
            .find(|path| path.is_file())
            .unwrap();
        symlink(python, dir.path().join("bin/python3")).unwrap();
        Self { dir }
    }

    fn project(&self) -> std::path::PathBuf {
        self.dir.path().join("project")
    }

    async fn run(&self, request: Value, case: &str) -> Vec<Value> {
        fs::write(self.project().join("case"), case).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_accordcode"))
            .current_dir(self.project())
            .env_clear()
            .env("PATH", self.dir.path().join("bin"))
            .env("HOME", self.dir.path().join("home"))
            .env("OPENAI_API_KEY", SECRET)
            .env("ANTHROPIC_API_KEY", SECRET)
            .env("CLAUDE_CODE_OAUTH_TOKEN", SECRET)
            .env("ACCORDCODE_TOKEN", SECRET)
            .args(["providers", "--stdio"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut input = child.stdin.take();
        input
            .as_mut()
            .unwrap()
            .write_all(format!("{}\n", json!({"version":1,"request":request})).as_bytes())
            .await
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut events = Vec::new();
        while let Some(line) = timeout(Duration::from_secs(8), output.next_line())
            .await
            .unwrap()
            .unwrap()
        {
            assert!(!line.contains(SECRET) && !line.contains("fixture private"));
            let event: Value = serde_json::from_str(&line).unwrap();
            if event["type"] == "approval" {
                assert!(event["summary"].as_str().unwrap().contains("git status"));
                assert_eq!(event["id"].as_str().unwrap().len(), 32);
                let command = match case {
                    "cancel" => Some(json!({"type":"cancel"})),
                    "eof" => {
                        drop(input.take());
                        None
                    }
                    "timeout" => None,
                    "stale" => Some(json!({"type":"decide","id":"40","allow":true})),
                    _ => Some(json!({"type":"decide","id":event["id"],"allow":case=="allow"})),
                };
                if let Some(command) = command {
                    input
                        .as_mut()
                        .unwrap()
                        .write_all(format!("{command}\n").as_bytes())
                        .await
                        .unwrap();
                }
            }
            events.push(event);
        }
        let mut err = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut err)
            .await
            .unwrap();
        assert!(err.is_empty());
        let status = child.wait().await.unwrap();
        assert!(status.success() || case == "bad_input");
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e["type"].as_str(), Some("finished" | "cancelled" | "error")))
                .count(),
            1,
            "{events:?}"
        );
        events
    }
}

fn turn(client: &str) -> Value {
    json!({"type":"native","client":client,"prompt":"fixture private prompt\nsecond line","timeout_ms":4000})
}

#[tokio::test]
async fn discovery_does_not_run_clients_or_trust_project_executables() {
    let f = Fixture::new();
    let client = f.dir.path().join("bin/claude");
    let target = f.project().join("claude");
    fs::rename(&client, &target).unwrap();
    symlink(target, &client).unwrap();
    let events = f.run(json!({"type":"discover"}), "discover").await;
    let clients = events[0]["catalog"]["native"].as_array().unwrap();
    assert_eq!(clients.len(), 3);
    for client in clients {
        assert_eq!(client["installed"], client["client"] != "claude");
        assert_eq!(client["billing"], "client_managed_unknown");
    }
    assert_eq!(
        f.run(turn("claude"), "absent").await.last().unwrap()["code"],
        "unavailable"
    );
    assert!(!f.project().join("starts").exists());
}

#[tokio::test]
async fn native_launch_approvals_deltas_usage_and_explicit_resume() {
    for client in ["codex", "claude", "opencode"] {
        let f = Fixture::new();
        let mut session = Value::Null;
        for case in ["allow", "deny", "resume"] {
            let mut request = turn(client);
            if case == "resume" {
                request["resume"] = session.clone();
            }
            let events = f.run(request, case).await;
            assert_eq!(
                events.last().unwrap()["type"],
                "finished",
                "{client} {case} {events:?}"
            );
            let find = |kind: &str| events.iter().find(|e| e["type"] == kind).unwrap();
            assert_eq!(find("session")["resumed"], case == "resume");
            session = find("session")["id"].clone();
            assert_eq!(find("approval")["id"], find("approval_closed")["id"]);
            assert_eq!(find("session_options")["resume"], true);
            if client != "opencode" {
                assert_eq!(
                    find("session_options")["current_model"],
                    format!("mock-{client}")
                );
            }
            assert!(find("tool")["phase"].is_string());
            assert_eq!(find("usage")["input"], 12);
            let text: String = events.iter().filter_map(|e| e["text"].as_str()).collect();
            if client == "codex" {
                assert_eq!(text, "hello [redacted]\nworld");
                assert_eq!(find("reconnect")["attempt"], 1);
            } else {
                assert_eq!(text, "hello world");
            }
        }
        assert_eq!(
            fs::read_to_string(f.project().join("starts"))
                .unwrap()
                .lines()
                .count(),
            3
        );
        assert!(!f.dir.path().join("home/.local").exists());
    }
}

#[tokio::test]
async fn cancellation_timeout_and_stale_decisions_interrupt_the_right_client() {
    for (client, case, terminal) in [
        ("codex", "cancel", "cancelled"),
        ("claude", "eof", "cancelled"),
        ("opencode", "cancel", "cancelled"),
        ("claude", "timeout", "error"),
        ("codex", "stale", "error"),
    ] {
        let f = Fixture::new();
        let mut request = turn(client);
        if case == "timeout" {
            request["timeout_ms"] = json!(700);
        }
        let events = f.run(request, case).await;
        let end = events.last().unwrap();
        assert_eq!(end["type"], terminal, "{client} {case} {events:?}");
        if case == "timeout" {
            assert_eq!(end["code"], "timeout");
        }
        if case == "stale" {
            assert_eq!(end["code"], "invalid_input");
        }
        assert!(
            f.project().join("interrupted").is_file(),
            "{client} {case} {events:?}"
        );
    }
}

#[tokio::test]
async fn malformed_truncated_and_hung_clients_do_not_replay() {
    for (case, code) in [
        ("invalid", "protocol"),
        ("oversized", "protocol"),
        ("disconnect", "disconnected"),
        ("hang", "timeout"),
    ] {
        let f = Fixture::new();
        let mut request = turn("codex");
        if case == "hang" {
            request["timeout_ms"] = json!(700);
        }
        let events = f.run(request, case).await;
        assert_eq!(events.last().unwrap()["code"], code, "{events:?}");
        assert_eq!(
            fs::read_to_string(f.project().join("starts")).unwrap(),
            "codex\n"
        );
        if case == "hang" && cfg!(target_os = "linux") {
            let pid = fs::read_to_string(f.project().join("pid")).unwrap();
            assert!(!Path::new("/proc").join(pid).exists());
        }
    }
}

#[tokio::test]
async fn credentials_paths_flags_and_invalid_resumes_are_rejected_before_launch() {
    let f = Fixture::new();
    for (field, value) in [
        ("api_key", SECRET),
        ("executable", "/bin/sh"),
        ("model", "--help"),
        ("model", SECRET),
        ("resume", "../file"),
        ("resume", "latest"),
    ] {
        let mut request = turn("claude");
        request[field] = json!(value);
        let events = f.run(request, "bad_input").await;
        assert_eq!(
            events.last().unwrap()["code"],
            "invalid_input",
            "{events:?}"
        );
    }
    assert!(!f.project().join("starts").exists());
}
