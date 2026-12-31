use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use accordcode_claude_bridge::{ClaudeProcessBridge, ProcessOptions};
use accordcode_connections::FileConnectionStore;
use accordcode_domain::{
    ApiProtocol, Cancellation, ClaudeBridge, ClaudeLaunch, ConnectionProfile, ConnectionStore,
    ErrorKind, Result, SecretRef, SecretStore, SecretValue,
};
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[derive(Default)]
struct FakeSecrets(Mutex<HashMap<SecretRef, SecretValue>>);
impl SecretStore for FakeSecrets {
    fn read(&self, reference: &SecretRef) -> Result<Option<SecretValue>> {
        self.0
            .lock()
            .unwrap()
            .get(reference)
            .map(|value| SecretValue::from_bytes(value.expose().to_vec()))
            .transpose()
    }
    fn write(&self, reference: &SecretRef, value: &SecretValue) -> Result<()> {
        self.0.lock().unwrap().insert(
            reference.clone(),
            SecretValue::from_bytes(value.expose().to_vec())?,
        );
        Ok(())
    }
    fn delete(&self, reference: &SecretRef) -> Result<()> {
        self.0.lock().unwrap().remove(reference);
        Ok(())
    }
}

struct Setup {
    root: PathBuf,
    store: Arc<FileConnectionStore<FakeSecrets>>,
    profile: ConnectionProfile,
}
impl Setup {
    fn new(url: String) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "accordcode-lifecycle-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        fs::create_dir(root.join("project")).unwrap();
        fs::create_dir(root.join("config")).unwrap();
        let store = Arc::new(
            FileConnectionStore::open(root.join("storage"), FakeSecrets::default()).unwrap(),
        );
        let profile = store
            .create(
                "dummy".to_owned(),
                url,
                ApiProtocol::AnthropicMessages,
                vec!["dummy-model".to_owned()],
                &SecretValue::from_bytes(b"dummy-upstream-key".to_vec()).unwrap(),
            )
            .unwrap()
            .profile;
        Self {
            root,
            store,
            profile,
        }
    }
    fn launch(&self, executable: PathBuf) -> ClaudeLaunch {
        ClaudeLaunch {
            executable,
            project_dir: self.root.join("project"),
            plugin_dir: PathBuf::new(),
        }
    }
    fn bridge(&self, arguments: Vec<std::ffi::OsString>) -> ClaudeProcessBridge<FakeSecrets> {
        ClaudeProcessBridge::new(
            self.store.clone(),
            self.profile.id.clone(),
            ProcessOptions {
                config_dir: Some(self.root.join("config")),
                arguments,
            },
        )
    }
}
impl Drop for Setup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[tokio::test]
async fn child_process_environment_is_scoped_settings_private_and_resources_are_removed() {
    let setup = Setup::new("http://127.0.0.1:9".to_owned());
    let script = setup.root.join("fake-claude");
    fs::write(&script, r#"#!/usr/bin/python3
import json, os, pathlib, stat, sys
settings = pathlib.Path(sys.argv[sys.argv.index('--settings') + 1])
assert stat.S_IMODE(settings.stat().st_mode) == 0o600
assert stat.S_IMODE(settings.parent.stat().st_mode) == 0o700
data = json.loads(settings.read_text())
assert data['env']['ANTHROPIC_BASE_URL'] == os.environ['ANTHROPIC_BASE_URL']
assert data['env']['ANTHROPIC_AUTH_TOKEN'] == os.environ['ANTHROPIC_AUTH_TOKEN']
assert len(os.environ['ANTHROPIC_AUTH_TOKEN']) == 64
assert os.environ['ANTHROPIC_AUTH_TOKEN'] != 'dummy-upstream-key'
assert 'ANTHROPIC_API_KEY' not in os.environ
assert os.environ['CLAUDE_CONFIG_DIR'].endswith('/config')
assert '--permission-mode' not in sys.argv
assert '--setting-sources' not in sys.argv
pathlib.Path('process-result.json').write_text(json.dumps({'url':os.environ['ANTHROPIC_BASE_URL'], 'settings':str(settings)}))
"#).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let original = std::env::var_os("ANTHROPIC_BASE_URL");
    setup
        .bridge(vec![])
        .run(&setup.launch(script), Cancellation::default())
        .await
        .unwrap();
    assert_eq!(std::env::var_os("ANTHROPIC_BASE_URL"), original);
    let result: Value =
        serde_json::from_slice(&fs::read(setup.root.join("project/process-result.json")).unwrap())
            .unwrap();
    assert!(!PathBuf::from(result["settings"].as_str().unwrap()).exists());
    assert!(
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(result["url"].as_str().unwrap())
            .send()
            .await
            .is_err()
    );
    setup.store.delete(&setup.profile.id).unwrap();
}

#[tokio::test]
async fn cancellation_reaps_child_kills_descendants_and_cleans_private_settings() {
    let setup = Setup::new("http://127.0.0.1:9".to_owned());
    let script = setup.root.join("fake-claude");
    fs::write(
        &script,
        r#"#!/usr/bin/python3
import json, pathlib, signal, subprocess, sys, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
child = subprocess.Popen(['/usr/bin/sleep', '60'])
settings = sys.argv[sys.argv.index('--settings') + 1]
pathlib.Path('child.tmp').write_text(json.dumps({'pid':child.pid,'settings':settings}))
pathlib.Path('child.tmp').replace('child.json')
while True:
    time.sleep(0.02)
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let cancellation = Cancellation::default();
    let bridge = setup.bridge(vec![]);
    let launch = setup.launch(script);
    let (result, data) = tokio::join!(bridge.run(&launch, cancellation.clone()), async {
        let path = setup.root.join("project/child.json");
        tokio::time::timeout(Duration::from_secs(3), async {
            while !path.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let data: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        cancellation.cancel();
        data
    });
    assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
    assert!(!PathBuf::from(data["settings"].as_str().unwrap()).exists());
    let pid = data["pid"].as_i64().unwrap() as i32;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let dead = kill(Pid::from_raw(pid), None::<Signal>).is_err()
                || fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                    stat.split(") ")
                        .nth(1)
                        .is_some_and(|tail| tail.starts_with('Z'))
                });
            if dead {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    setup.store.delete(&setup.profile.id).unwrap();
}

#[tokio::test]
async fn failed_launch_and_reserved_settings_do_not_leave_gateway_running() {
    let setup = Setup::new("http://127.0.0.1:9".to_owned());
    assert!(
        setup
            .bridge(vec![])
            .run(
                &setup.launch(setup.root.join("missing")),
                Cancellation::default()
            )
            .await
            .is_err()
    );
    assert_eq!(
        setup
            .bridge(vec!["--settings=forbidden".into()])
            .run(
                &setup.launch("/usr/bin/true".into()),
                Cancellation::default()
            )
            .await
            .unwrap_err()
            .kind,
        ErrorKind::InvalidInput
    );
    assert_eq!(
        setup
            .bridge(vec![])
            .append_plan("dummy")
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Unsupported
    );
    setup.store.delete(&setup.profile.id).unwrap();
}

#[tokio::test]
async fn dropping_run_future_stops_child_and_gateway() {
    let setup = Setup::new("http://127.0.0.1:9".to_owned());
    let script = setup.root.join("fake-drop");
    fs::write(&script, r#"#!/usr/bin/python3
import json, os, pathlib, sys, time
pathlib.Path('drop.tmp').write_text(json.dumps({'pid':os.getpid(),'url':os.environ['ANTHROPIC_BASE_URL'],'settings':sys.argv[sys.argv.index('--settings')+1]}))
pathlib.Path('drop.tmp').replace('drop.json')
time.sleep(60)
"#).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let bridge = setup.bridge(vec![]);
    let launch = setup.launch(script);
    let mut run = bridge.run(&launch, Cancellation::default());
    let path = setup.root.join("project/drop.json");
    tokio::select! {
        result = &mut run => panic!("unexpected exit: {result:?}"),
        _ = async { while !path.exists() { tokio::time::sleep(Duration::from_millis(5)).await; } } => {},
    }
    let result: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    drop(run);
    assert!(!PathBuf::from(result["settings"].as_str().unwrap()).exists());
    let pid = result["pid"].as_i64().unwrap() as i32;
    tokio::time::timeout(Duration::from_secs(2), async {
        while kill(Pid::from_raw(pid), None::<Signal>).is_ok() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(result["url"].as_str().unwrap())
            .send()
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "explicit opt-in: requires a controlling terminal"]
async fn inherited_terminal_foreground_and_attributes_are_restored() {
    use nix::{sys::termios::tcgetattr, unistd::tcgetpgrp};
    use std::io::IsTerminal;
    assert!(std::io::stdin().is_terminal());
    let terminal = fs::File::options()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .unwrap();
    let previous = tcgetpgrp(&terminal).unwrap();
    let attributes = tcgetattr(&terminal).unwrap();
    let setup = Setup::new("http://127.0.0.1:9".to_owned());
    let script = setup.root.join("fake-claude-tty");
    fs::write(
        &script,
        r#"#!/usr/bin/python3
import os, signal, sys, termios
signal.signal(signal.SIGTTIN, signal.SIG_DFL)
while os.tcgetpgrp(sys.stdin.fileno()) != os.getpgrp():
    os.kill(os.getpid(), signal.SIGTTIN)
assert os.isatty(0) and os.isatty(1)
attributes = termios.tcgetattr(0)
attributes[3] &= ~termios.ECHO
termios.tcsetattr(0, termios.TCSANOW, attributes)
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    setup
        .bridge(vec![])
        .run(&setup.launch(script), Cancellation::default())
        .await
        .unwrap();
    assert_eq!(tcgetpgrp(&terminal).unwrap(), previous);
    assert_eq!(tcgetattr(&terminal).unwrap(), attributes);
}

async fn request_body(socket: &mut TcpStream) -> (String, Value) {
    let mut bytes = Vec::new();
    let end = loop {
        let mut buffer = [0; 8192];
        let size = socket.read(&mut buffer).await.unwrap();
        assert!(size > 0);
        bytes.extend_from_slice(&buffer[..size]);
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let headers = std::str::from_utf8(&bytes[..end]).unwrap();
    let path = headers
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    let key = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("x-api-key"))
        .unwrap()
        .1
        .trim();
    assert_eq!(key, "dummy-upstream-key");
    let length: usize = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .unwrap()
        .1
        .trim()
        .parse()
        .unwrap();
    while bytes.len() < end + length {
        let mut buffer = [0; 8192];
        let size = socket.read(&mut buffer).await.unwrap();
        assert!(size > 0);
        bytes.extend_from_slice(&buffer[..size]);
    }
    (
        path,
        serde_json::from_slice(&bytes[end..end + length]).unwrap(),
    )
}

fn message_stream(model: &str, tool: Option<&PathBuf>) -> String {
    let mut events = vec![(
        "message_start",
        json!({"type":"message_start","message":{"id":"msg_native_probe","type":"message","role":"assistant","model":model,"content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":0}}}),
    )];
    let (block, delta, reason) = if let Some(path) = tool {
        (
            json!({"type":"tool_use","id":"call_native_read","name":"Read","input":{}}),
            json!({"type":"input_json_delta","partial_json":json!({"file_path":path}).to_string()}),
            "tool_use",
        )
    } else {
        (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":"ACCORD_NATIVE_GATEWAY_OK"}),
            "end_turn",
        )
    };
    events.extend([
        ("content_block_start", json!({"type":"content_block_start","index":0,"content_block":block})),
        ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":delta})),
        ("content_block_stop", json!({"type":"content_block_stop","index":0})),
        ("message_delta", json!({"type":"message_delta","delta":{"stop_reason":reason,"stop_sequence":null},"usage":{"output_tokens":4}})),
        ("message_stop", json!({"type":"message_stop"})),
    ]);
    events
        .into_iter()
        .map(|(name, data)| format!("event: {name}\ndata: {data}\n\n"))
        .collect()
}

#[tokio::test]
#[ignore = "explicit opt-in: starts the separately installed Claude with only mock upstream and temporary config"]
async fn installed_claude_uses_gateway_native_read_instructions_skills_and_hooks() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let setup = Setup::new(format!("http://{}", listener.local_addr().unwrap()));
    let project = setup.root.join("project");
    let hook_log = setup.root.join("hook-events");
    fs::write(project.join("CLAUDE.md"), "ACCORD_NATIVE_CLAUDE_MD_04\n").unwrap();
    fs::write(project.join("dummy.txt"), "ACCORD_NATIVE_READ_CONTENT\n").unwrap();
    fs::create_dir_all(project.join(".claude/skills/accord-native")).unwrap();
    fs::write(
        project.join(".claude/skills/accord-native/SKILL.md"),
        "---\nname: accord-native\ndescription: ACCORD_NATIVE_SKILL_04\n---\nLocal dummy skill.\n",
    )
    .unwrap();
    let hook = setup.root.join("hook.py");
    fs::write(&hook, format!("import json,pathlib,sys\nvalue=json.load(sys.stdin)\nwith pathlib.Path({:?}).open('a') as output: output.write(value.get('hook_event_name','unknown')+'\\n')\n", hook_log.to_str().unwrap())).unwrap();
    let mut hooks = serde_json::Map::new();
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
    ] {
        hooks.insert(event.to_owned(), json!([{"hooks":[{"type":"command","command":format!("/usr/bin/python3 {}", hook.display())}]}]));
    }
    fs::write(
        setup.root.join("config/settings.json"),
        json!({"hooks":hooks}).to_string(),
    )
    .unwrap();
    let records = Arc::new(Mutex::new(Vec::new()));
    let captured = records.clone();
    let input_file = project.join("dummy.txt");
    let mock = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (path, body) = request_body(&mut socket).await;
            captured.lock().unwrap().push(body.clone());
            let (content_type, reply) = if path.starts_with("/v1/messages/count_tokens") {
                ("application/json", "{\"input_tokens\":10}".to_owned())
            } else {
                assert!(path.starts_with("/v1/messages"));
                let results = body["messages"].as_array().unwrap().iter().any(|message| {
                    message["content"].as_array().is_some_and(|blocks| {
                        blocks.iter().any(|block| block["type"] == "tool_result")
                    })
                });
                (
                    "text/event-stream",
                    message_stream(
                        body["model"].as_str().unwrap(),
                        if results { None } else { Some(&input_file) },
                    ),
                )
            };
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            );
            let _ = socket.write_all(headers.as_bytes()).await;
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    let bridge = setup.bridge(vec![
        "--print".into(),
        "--output-format".into(),
        "json".into(),
        "--model".into(),
        "dummy-model".into(),
        "Read the local dummy.txt using your native Read tool, then answer.".into(),
    ]);
    let launch = setup.launch(PathBuf::from("claude"));
    let cancellation = Cancellation::default();
    let run = bridge.run(&launch, cancellation.clone());
    tokio::pin!(run);
    let result = tokio::select! {
        result = &mut run => result,
        _ = tokio::time::sleep(Duration::from_secs(40)) => { cancellation.cancel(); run.await },
    };
    mock.abort();
    result.unwrap();
    let records = records.lock().unwrap();
    assert!(
        records
            .iter()
            .any(|body| body.to_string().contains("ACCORD_NATIVE_CLAUDE_MD_04"))
    );
    assert!(
        records
            .iter()
            .any(|body| body.to_string().contains("ACCORD_NATIVE_SKILL_04"))
    );
    assert!(records.iter().any(|body| {
        body["tools"].as_array().is_some_and(|tools| {
            tools.iter().any(|tool| tool["name"] == "Read")
                && tools.iter().any(|tool| tool["name"] == "Write")
        })
    }));
    assert!(
        records
            .iter()
            .any(|body| body.to_string().contains("ACCORD_NATIVE_READ_CONTENT"))
    );
    let hooks = fs::read_to_string(hook_log).unwrap();
    for expected in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
    ] {
        assert!(hooks.contains(expected), "{expected}");
    }
}
