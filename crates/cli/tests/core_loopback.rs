//! Linux acceptance test. No user profile, keyring or external endpoint.
use accordcode_connections::FileConnectionStore;
use accordcode_domain::{ApiProtocol, Result, SecretRef, SecretStore, SecretValue};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::Duration,
};

struct Dummy;
impl SecretStore for Dummy {
    fn read(&self, _: &SecretRef) -> Result<Option<SecretValue>> {
        Ok(None)
    }
    fn write(&self, _: &SecretRef, _: &SecretValue) -> Result<()> {
        Ok(())
    }
    fn delete(&self, _: &SecretRef) -> Result<()> {
        Ok(())
    }
}

fn receive(listener: &TcpListener) -> (std::net::TcpStream, Value) {
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => panic!("missing loopback request: {e}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&stream);
    let mut size = 0;
    for line in reader.by_ref().lines() {
        let line = line.unwrap();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.to_lowercase().strip_prefix("content-length: ") {
            size = n.parse().unwrap();
        }
    }
    let mut buf = vec![0; size];
    reader.read_exact(&mut buf).unwrap();
    (stream, serde_json::from_slice(&buf).unwrap())
}

fn respond(listener: &TcpListener, delta: Value) -> Value {
    let (mut stream, request) = receive(listener);
    let reason = if delta.get("tool_calls").is_some() {
        "tool_calls"
    } else {
        "stop"
    };
    let event = json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
    write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\ndata: [DONE]\n\n").unwrap();
    request
}

fn tools(req: &Value) -> Vec<&str> {
    req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| v["function"]["name"].as_str().unwrap())
        .collect()
}

fn call(name: &str, input: Value) -> Value {
    json!({"tool_calls":[{"index":0,"id":format!("call_{name}"),"type":"function","function":{"name":name,"arguments":input.to_string()}}]})
}

fn check_compaction(
    listener: TcpListener,
    storage: &std::path::Path,
    cli: &impl Fn(&[&str]) -> String,
) {
    let server = std::thread::spawn(move || {
        for i in 0..4 {
            respond(&listener, json!({"content":format!("answer {i}")}));
        }
        let summary = respond(&listener, json!({"content":"remembered decision"}));
        let next = respond(&listener, json!({"content":"continued"}));
        let resumed = respond(&listener, json!({"content":"restored"}));
        (summary, next, resumed)
    });
    let id = "compactcheck";
    cli(&["--print", "initial decision", "--session-id", id]);
    for prompt in ["second", "third", "fourth"] {
        cli(&["--print", prompt, "--resume", id]);
    }
    let config = storage.join("config.json");
    assert!(!config.exists());
    fs::write(&config, r#"{"context_window":1000}"#).unwrap();
    cli(&["--print", &"long prompt ".repeat(800), "--resume", id]);
    fs::remove_file(config).unwrap();
    cli(&["--print", "after restart", "--resume", id]);
    let (summary, next, resumed) = server.join().unwrap();
    assert!(summary["messages"].to_string().contains("initial decision"));
    assert!(tools(&summary).is_empty());
    for req in [next, resumed] {
        let messages = req["messages"].to_string();
        assert!(
            messages.contains("remembered decision")
                && messages.contains("answer 3")
                && messages.contains("long prompt")
                && !messages.contains("initial decision")
        );
    }
}

fn check_workspace(listener: TcpListener, cwd: &std::path::Path, cli: &impl Fn(&[&str]) -> String) {
    let shared = cwd.parent().unwrap().join("shared");
    fs::create_dir(&shared).unwrap();
    let notebook = shared.join("example.ipynb");
    fs::write(&notebook,json!({"cells":[{"cell_type":"code","source":["print(","42)"],"outputs":[{"text":"hidden output"}]}]}).to_string()).unwrap();
    for path in ["a.py", "b.py"] {
        fs::write(cwd.join(path), "old = 0").unwrap();
    }
    let server = std::thread::spawn(move || {
        let first = respond(
            &listener,
            json!({"tool_calls":[
                {"id":"exact-10","index":1,"type":"function","function":{"name":"read_file","arguments":json!({"path":"a.py"}).to_string()}},
                {"id":"exact-1","index":0,"type":"function","function":{"name":"read_file","arguments":json!({"path":notebook}).to_string()}}
            ]}),
        );
        let second = respond(
            &listener,
            call(
                "apply_patch",
                json!({"edits":[
                    {"path":"a.py","old_string":"old = 0","new_string":"a = 1"},
                    {"path":"b.py","old_string":"old = 0","new_string":"b = 2"}
                ]}),
            ),
        );
        let third = respond(&listener, json!({"content":"checked"}));
        (first, second, third)
    });
    let output = cli(&[
        "--print",
        "check workspace",
        "--output-format",
        "stream-json",
        "--permission-mode",
        "auto",
        "--sandbox",
        "workspace-write",
        "--add-dir",
        shared.to_str().unwrap(),
        "--allowed-tools",
        "read_file,apply_patch,lsp,bash",
        "--disallowed-tools",
        "bash",
    ]);
    assert!(output.contains("checked"));
    let records = output
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|v| v["name"] == "read_file")
        .map(|v| (v["type"].clone(), v["id"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        records,
        ["tool_start", "tool_start", "tool_result", "tool_result"]
            .into_iter()
            .zip(["exact-1", "exact-10", "exact-1", "exact-10"])
            .map(|(event, id)| (json!(event), json!(id)))
            .collect::<Vec<_>>()
    );
    let (first, second, third) = server.join().unwrap();
    #[cfg(target_os = "linux")]
    {
        let system = first["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "system" || m["role"] == "developer")
            .expect("missing system prompt");
        let body = system["content"].to_string();
        assert!(body.contains("Linux environment"), "{body}");
        assert!(body.contains("tools_on_path") && body.contains("process_metadata_only"));
        assert!(!body.contains("ssh_auth_sock") && !body.contains("dummy-test-key"));
    }
    let names = tools(&first);
    assert!(!names.contains(&"bash") && names.contains(&"lsp") && names.contains(&"apply_patch"));
    let results = second["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["role"] == "tool")
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["tool_call_id"], "exact-1");
    assert_eq!(results[1]["tool_call_id"], "exact-10");
    assert!(results[1]["content"].as_str().unwrap().contains("old = 0"));
    let view = second["messages"].to_string();
    assert!(
        view.contains("print(42)") && !view.contains("hidden output"),
        "{view}"
    );
    assert_eq!(fs::read_to_string(cwd.join("a.py")).unwrap(), "a = 1");
    assert_eq!(fs::read_to_string(cwd.join("b.py")).unwrap(), "b = 2");
    let result = third["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .to_string();
    assert!(
        result.contains("LSP (a.py)") && result.contains("checked a = 1"),
        "{result}"
    );
    assert!(
        result.contains("LSP (b.py)") && result.contains("checked b = 2"),
        "{result}"
    );
}

#[test]
#[ignore = "requires Linux bubblewrap, python3, timeout and /usr/bin/secret-tool mount point"]
fn detached_retry_scout_and_council() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cwd = root.join("repo");
    fs::create_dir(&cwd).unwrap();
    fs::write(cwd.join("sample.txt"), "before_change\n").unwrap();
    let storage = root.join("storage");
    let helper = root.join("fake");
    fs::write(&helper, "#!/bin/sh\nprintf dummy-test-key\n").unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let lsp = root.join("mock-lsp");
    fs::write(
        &lsp,
        r#"#!/usr/bin/python3
import sys,json
def read():
    size=int(sys.stdin.buffer.readline().split(b':')[1])
    sys.stdin.buffer.readline()
    return json.loads(sys.stdin.buffer.read(size))
def send(**data):
    payload=json.dumps(dict(jsonrpc='2.0',**data)).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n'%len(payload)+payload)
    sys.stdout.buffer.flush()
read()
send(id=1,result=dict(capabilities={}))
read()
doc=read()['params']['textDocument']
diag=dict(range=dict(start=dict(line=0,character=0)),message='checked '+doc['text'])
send(method='textDocument/publishDiagnostics',params=dict(uri=doc['uri'],diagnostics=[diag]))
"#,
    )
    .unwrap();
    fs::set_permissions(&lsp, fs::Permissions::from_mode(0o700)).unwrap();
    let invoke = |args: &[&str]| {
        Command::new("/usr/bin/timeout")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root)
            .env("ACCORDCODE_LSP", &lsp)
            .args([
                "15",
                "/usr/bin/bwrap",
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--bind",
            ])
            .arg(root)
            .arg(root)
            .arg("--ro-bind")
            .arg(&helper)
            .args(["/usr/bin/secret-tool", "--"])
            .arg(env!("CARGO_BIN_EXE_accordcode"))
            .args(args)
            .arg("--storage")
            .arg(&storage)
            .current_dir(&cwd)
            .output()
            .unwrap()
    };
    let cli = |args: &[&str]| {
        let out = invoke(args);
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            out.status.success(),
            "{args:?} {text}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        text.trim().to_owned()
    };
    let id = cli(&[
        "--bg",
        "delegated task",
        "--sandbox",
        "read-only",
        "--no-network",
        "--allowed-tools",
        "scout,grep",
    ]);
    let wait = |id: &str, expected: &str| {
        let task = storage.join("tasks").join(id);
        for _ in 0..200 {
            let state: Value =
                serde_json::from_slice(&fs::read(task.join("state")).unwrap()).unwrap();
            if state["status"] == expected
                && fs::File::open(task.join("alive"))
                    .unwrap()
                    .try_lock()
                    .is_ok()
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "expected {expected}: {}",
            fs::read_to_string(task.join("log")).unwrap()
        );
    };
    wait(&id, "failed");
    let stopped = cli(&["--bg", "stop during retry"]);
    wait(&stopped, "failed");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let store = FileConnectionStore::open(&storage, Dummy).unwrap();
    let saved = store
        .create(
            "test".into(),
            format!("http://{}/v1", listener.local_addr().unwrap()),
            ApiProtocol::OpenAiChatCompletions,
            vec!["test".into()],
            &SecretValue::from_bytes(b"dummy-test-key".to_vec()).unwrap(),
        )
        .unwrap();
    store.select_connection(&saved.profile.id).unwrap();
    check_workspace(listener.try_clone().unwrap(), &cwd, &cli);
    check_compaction(listener.try_clone().unwrap(), &storage, &cli);
    for finish in ["length", "disconnect"] {
        let provider = listener.try_clone().unwrap();
        let mock = std::thread::spawn(move || {
            let (mut stream, _) = receive(&provider);
            let delta = call(
                "write_file",
                json!({"path":"unsafe.txt","content":"unexpected"}),
            );
            let event = json!({"choices":[{"index":0,"delta":delta,"finish_reason":if finish=="length"{"length"}else{"tool_calls"}}]});
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n").unwrap();
            if finish == "length" {
                write!(stream, "data: [DONE]\n\n").unwrap();
            }
        });
        let result = invoke(&[
            "--print",
            "uncertain",
            "--permission-mode",
            "auto",
            "--sandbox",
            "workspace-write",
        ]);
        mock.join().unwrap();
        assert!(!result.status.success() && result.status.code() != Some(124));
        assert!(!cwd.join("unsafe.txt").exists());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
    let config = storage.join("config.json");
    fs::write(
        &config,
        r#"{"permissions":{"allow":["bash","write_file:blocked.txt"],"deny":[]}}"#,
    )
    .unwrap();
    let provider = listener.try_clone().unwrap();
    let mock = std::thread::spawn(move || {
        respond(
            &provider,
            call(
                "write_file",
                json!({"path":"blocked.txt","content":"denied"}),
            ),
        );
        let denied = respond(
            &provider,
            call("bash", json!({"command":"touch blocked.txt"})),
        );
        let shell = respond(&provider, json!({"content":"finished"}));
        for req in [denied, shell] {
            assert!(
                req["messages"].as_array().unwrap().last().unwrap()["content"]
                    .as_str()
                    .unwrap()
                    .contains("Permission denied")
            );
        }
    });
    cli(&["--print", "ask test", "--sandbox", "workspace-write"]);
    mock.join().unwrap();
    assert!(!cwd.join("blocked.txt").exists());
    fs::remove_file(config).unwrap();
    // Crash window: dispatch and effect survived, result record did not.
    let provider = listener.try_clone().unwrap();
    let mock = std::thread::spawn(move || {
        for index in 0..2 {
            let mut effect = call("bash", json!({"command":"printf x >> counter","tty":false}));
            effect["tool_calls"][0]["id"] = json!(format!("command-{index}"));
            let previous = respond(&provider, effect);
            let result = respond(&provider, json!({"content":"finished"}));
            if index == 1 {
                assert!(previous["messages"].to_string().contains("Outcome unknown"));
                assert!(
                    result["messages"]
                        .to_string()
                        .contains("Possible replay blocked")
                );
            }
        }
    });
    let args = [
        "--print",
        "check crash",
        "--permission-mode",
        "auto",
        "--sandbox",
        "workspace-write",
        "--no-network",
    ];
    cli(&[args.as_slice(), &["--session-id", "crashfixture"]].concat());
    assert_eq!(fs::read(cwd.join("counter")).unwrap(), b"x");
    let path = storage.join("sessions/crashfixture.jsonl");
    let log = fs::read_to_string(&path).unwrap();
    let committed = log
        .split_inclusive('\n')
        .take_while(|line| serde_json::from_str::<Value>(line).unwrap()["type"] != "tool_result")
        .collect::<String>();
    assert!(committed.len() < log.len());
    fs::write(&path, format!("{committed}{{\"type\":")).unwrap();
    cli(&[args.as_slice(), &["--resume", "crashfixture"]].concat());
    mock.join().unwrap();
    assert_eq!(fs::read(cwd.join("counter")).unwrap(), b"x");
    let script = cwd.join("probe.py");
    let provider = listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let mut batch = call(
            "write_file",
            json!({"path":"probe.py","content":"import sys\nprint(19*73)\nprint(37*43, file=sys.stderr)\n"}),
        );
        let mut shell = call("bash", json!({"command":"python3 probe.py","tty":false}));
        shell["tool_calls"][0]["index"] = json!(1);
        batch["tool_calls"]
            .as_array_mut()
            .unwrap()
            .push(shell["tool_calls"][0].clone());
        respond(&provider, batch);
        let executed = respond(&provider, call("delete_file", json!({"path":"probe.py"})));
        let deleted = respond(&provider, json!({"content":"finished"}));
        (executed, deleted)
    });
    let config = storage.join("config.json");
    fs::write(&config,r#"{"permissions":{"allow":["write_file:probe.py","bash","delete_file:probe.py"],"deny":[]}}"#).unwrap();
    let output = cli(&[
        "--print",
        "test real tools",
        "--permission-mode",
        "auto",
        "--output-format",
        "stream-json",
        "--sandbox",
        "workspace-write",
        "--no-network",
    ]);
    fs::remove_file(config).unwrap();
    let (executed, deleted) = server.join().unwrap();
    let messages = executed["messages"].to_string();
    assert!(
        messages.contains("1387") && messages.contains("1591") && messages.contains("exit code 0"),
        "{messages}"
    );
    assert!(deleted["messages"].to_string().contains("deleted probe.py"));
    assert!(!script.exists());
    for (stream, value) in [("stdout", "1387"), ("stderr", "1591")] {
        assert!(
            output.lines().any(|line| line.contains("tool_output")
                && line.contains(stream)
                && line.contains(value)),
            "{output}"
        );
    }
    assert_eq!(cli(&["tasks", "resume", &stopped]), stopped);
    let (pending, request) = receive(&listener);
    assert!(request.to_string().contains("stop during retry"));
    cli(&["tasks", "queue", &stopped, "must stay queued"]);
    cli(&["tasks", "stop", &stopped]);
    wait(&stopped, "cancelled");
    drop(pending);
    let state: Value = serde_json::from_slice(
        &fs::read(storage.join("tasks").join(&stopped).join("state")).unwrap(),
    )
    .unwrap();
    assert_eq!(state["queue"], json!(["must stay queued"]));
    let (release, queued) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        queued.recv_timeout(Duration::from_secs(10)).unwrap();
        let mut requests = vec![];
        for delta in [
            json!({"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"scout","arguments":"{\"task\":\"inspect repo\"}"}}]}),
            json!({"content":"scout report"}),
            json!({"content":"retry complete"}),
            json!({"content":"follow-up complete"}),
            #[cfg(feature = "council")]
            json!({"content":"{\"steps\":[\"check\"],\"files_to_touch\":[\"sample.txt\"],\"risks\":[]}"}),
            #[cfg(feature = "council")]
            json!({"content":"APPROVE"}),
            #[cfg(feature = "council")]
            json!({"tool_calls":[{"index":0,"id":"call_edit","type":"function","function":{"name":"edit_file","arguments":json!({"path":"sample.txt","old_string":"before_change","new_string":"after_change"}).to_string()}}]}),
            #[cfg(feature = "council")]
            json!({"content":"implementation complete"}),
            #[cfg(feature = "council")]
            json!({"content":"APPROVE"}),
            #[cfg(feature = "council")]
            json!({"content":"{\"steps\":[\"inspect\"],\"files_to_touch\":[],\"risks\":[]}"}),
            #[cfg(feature = "council")]
            json!({"content":"APPROVE"}),
        ] {
            requests.push(respond(&listener, delta));
        }
        requests
    });
    assert_eq!(cli(&["tasks", "resume", &id]), id);
    cli(&["tasks", "queue", &id, "queued input"]);
    release.send(()).unwrap();
    wait(&id, "done");
    let logs = cli(&["tasks", "logs", &id]);
    assert!(logs.contains("retry complete") && logs.contains("follow-up complete"));
    #[cfg(feature = "council")]
    {
        let output = cli(&[
            "--plain",
            "--arena",
            "test council",
            "--permission-mode",
            "auto",
            "--sandbox",
            "workspace-write",
            "--no-network",
            "--allowed-tools",
            "grep,edit_file,web_fetch",
        ]);
        assert!(output.contains("implementation complete"), "{output}");
        let plan = cli(&[
            "--plain",
            "--arena",
            "plan only",
            "--sandbox",
            "read-only",
            "--no-network",
        ]);
        assert!(
            plan.contains("planner") && plan.contains("critic") && !plan.contains("◆ implementer"),
            "{plan}"
        );
    }
    let requests = server.join().unwrap();
    #[cfg(feature = "council")]
    assert_eq!(
        fs::read_to_string(cwd.join("sample.txt")).unwrap(),
        "after_change\n"
    );
    assert!(requests[3].to_string().contains("queued input"));
    #[cfg(feature = "council")]
    assert!(requests[8].to_string().contains("after_change"));
    assert_eq!(tools(&requests[1]), ["grep"]);
    assert!(requests[2].to_string().contains("scout report"));
    for (i, request) in requests.iter().enumerate() {
        let names = tools(request);
        assert!(!names.contains(&"web_fetch"));
        assert_eq!(names.contains(&"edit_file"), matches!(i, 6 | 7));
    }
}
