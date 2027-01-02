//! Owner-only extension and MCP contracts, exercised through the real HTTP server.
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Barrier},
    time::Duration,
};

use serde_json::{Value, json};

const TOKEN: &str = "extensions-integration-owner-123456789";
const EXTENSIONS: &str = "/api/v1/desktop/extensions";
const PLUGINS: &str = "/api/v1/desktop/extensions/plugins";
const SKILLS: &str = "/api/v1/desktop/extensions/skills";
const MCP: &str = "/api/v1/desktop/mcp";

struct Server {
    child: Child,
    port: u16,
}

impl Server {
    fn start(base: &Path, flags: &[&str]) -> Self {
        let home = base.join("home");
        let work = base.join("work");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&work).unwrap();
        fs::set_permissions(base, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_accordcode"))
            .args(["serve", "--storage"])
            .arg(base.join("storage"))
            .arg("--cwd")
            .arg(&work)
            .args(["--port", "0", "--token", TOKEN])
            .args(flags)
            .env("HOME", &home)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(url) = line.strip_prefix("ACCORDCODE_SERVER_URL=") {
                    let _ = tx.send(url.rsplit(':').next().unwrap().parse::<u16>().unwrap());
                }
            }
        });
        let port = match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(port) => port,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("server did not start: {error}");
            }
        };
        Self { child, port }
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        request(self.port, method, path, Some(TOKEN), body)
    }

    fn ok(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, result) = self.call(method, path, body);
        assert_eq!(status, 200, "{method} {path}: {result}");
        result
    }

    fn snapshot(&self) -> Value {
        self.ok("GET", EXTENSIONS, None)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status();
        for _ in 0..50 {
            if self.child.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn request(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let body = body.map(|body| body.to_string()).unwrap_or_default();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let auth = token
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (
        status,
        serde_json::from_str(body).unwrap_or_else(|_| json!({"raw":body})),
    )
}

fn rejected(result: (u16, Value)) {
    assert!(
        (400..600).contains(&result.0),
        "unexpected success: {result:?}"
    );
}

fn write(path: impl AsRef<Path>, contents: &str) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn source(base: &Path) -> PathBuf {
    let source = base.join("source");
    write(
        source.join("commands/check.md"),
        "Inspect the current project.\n",
    );
    write(
        source.join("skills/fixture/SKILL.md"),
        "---\nname: fixture\ndescription: Local test instructions\n---\nRead the project.\n",
    );
    source
}

fn plugin<'a>(snapshot: &'a Value, name: &str) -> &'a Value {
    snapshot["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == name)
        .unwrap()
}

fn skill<'a>(snapshot: &'a Value, name: &str) -> &'a Value {
    snapshot["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == name)
        .unwrap()
}

fn install(server: &Server, name: &str, source: &Path) {
    server.ok(
        "POST",
        PLUGINS,
        Some(json!({"action":"install","name":name,"source":source})),
    );
}

#[test]
fn plugin_lifecycle_requires_confirmation_and_never_executes_imported_code() {
    let temp = tempfile::tempdir().unwrap();
    let source = source(temp.path());
    let marker = temp.path().join("executed");
    write(source.join(".claude-plugin/plugin.json"), &json!({"name":"fixture","version":"1.0.0","hooks":"./hooks.json","mcpServers":"./mcp.json"}).to_string());
    write(source.join("hooks.json"), &json!({"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":format!("touch {}",marker.display())}]}]}}).to_string());
    write(
        source.join("package.json"),
        &json!({"scripts":{"postinstall":format!("touch {}",marker.display())}}).to_string(),
    );
    write(
        source.join("run.sh"),
        &format!("#!/bin/sh\ntouch {}\n", marker.display()),
    );
    let server = Server::start(temp.path(), &[]);
    server.ok(
        "POST",
        PLUGINS,
        Some(json!({"action":"browse","source":source})),
    );
    install(&server, "fixture", &source);
    let package = temp.path().join("home/.accordcode/plugins/fixture");
    assert!(package.join(".accordcode-disabled").is_dir());
    assert!(!marker.exists());
    for name in [
        "hooks.json",
        "mcp.json",
        "package.json",
        "run.sh",
        ".claude-plugin",
    ] {
        assert!(
            !package.join(name).exists(),
            "executable metadata copied: {name}"
        );
    }
    assert_eq!(plugin(&server.snapshot(), "fixture")["enabled"], false);
    rejected(server.call(
        "POST",
        PLUGINS,
        Some(json!({"action":"install","name":"fixture","source":source})),
    ));
    for action in ["enable", "disable"] {
        server.ok(
            "POST",
            PLUGINS,
            Some(json!({"action":action,"name":"fixture"})),
        );
        assert_eq!(
            plugin(&server.snapshot(), "fixture")["enabled"],
            action == "enable"
        );
    }
    let revision = plugin(&server.snapshot(), "fixture")["revision"].clone();
    for bad in [
        json!({"action":"uninstall","name":"fixture","revision":revision}),
        json!({"action":"uninstall","name":"fixture","confirm":true,"revision":revision}),
        json!({"action":"uninstall","name":"fixture","confirm":"other","revision":revision}),
        json!({"action":"uninstall","name":"fixture","confirm":"fixture","revision":"stale"}),
        json!({"action":"uninstall","name":"../fixture","confirm":"../fixture","revision":revision}),
        json!({"action":"uninstall","name":"fixture","confirm":"fixture","revision":revision,"path":"/"}),
    ] {
        rejected(server.call("POST", PLUGINS, Some(bad)));
        assert!(package.join("commands/check.md").is_file());
    }
    write(package.join("commands/check.md"), "Changed after review.\n");
    rejected(server.call(
        "POST",
        PLUGINS,
        Some(
            json!({"action":"uninstall","name":"fixture","confirm":"fixture","revision":revision}),
        ),
    ));
    let revision = plugin(&server.snapshot(), "fixture")["revision"].clone();
    server.ok(
        "POST",
        PLUGINS,
        Some(
            json!({"action":"uninstall","name":"fixture","confirm":"fixture","revision":revision}),
        ),
    );
    assert!(!package.exists());
    assert!(!marker.exists());
    drop(server);
    let server = Server::start(temp.path(), &[]);
    assert!(server.snapshot()["plugins"].as_array().unwrap().is_empty());
}

#[test]
fn malicious_plugin_manifests_and_symlinks_cannot_escape_import_or_removal() {
    let temp = tempfile::tempdir().unwrap();
    let outside = temp.path().join("outside");
    write(outside.join("commands/secret.md"), "private sentinel");
    let source = temp.path().join("malicious");
    write(
        source.join(".claude-plugin/marketplace.json"),
        &json!({"plugins":[
            {"name":"escape","source":"./../outside"},
            {"name":"absolute","source":outside},
            {"name":"components","source":"./","commands":["./../outside/commands/secret.md"]},
            {"name":"link","source":"./linked"}
        ]})
        .to_string(),
    );
    symlink(&outside, source.join("linked")).unwrap();
    let server = Server::start(temp.path(), &[]);
    for name in [
        "escape",
        "absolute",
        "components",
        "link",
        "../outside",
        "a/b",
        "",
    ] {
        rejected(server.call(
            "POST",
            PLUGINS,
            Some(json!({"action":"install","name":name,"source":source})),
        ));
    }
    assert_eq!(
        fs::read_to_string(outside.join("commands/secret.md")).unwrap(),
        "private sentinel"
    );
    assert!(server.snapshot()["plugins"].as_array().unwrap().is_empty());
    let plugins = temp.path().join("home/.accordcode/plugins");
    fs::create_dir_all(&plugins).unwrap();
    symlink(&outside, plugins.join("linked")).unwrap();
    for action in ["enable", "disable", "uninstall"] {
        rejected(server.call(
            "POST",
            PLUGINS,
            Some(
                json!({"action":action,"name":"linked","confirm":"linked","revision":"irrelevant"}),
            ),
        ));
    }
    assert_eq!(
        fs::read_to_string(outside.join("commands/secret.md")).unwrap(),
        "private sentinel"
    );
}

#[test]
fn standalone_skill_delete_checks_identity_revision_and_preserves_resources() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("home/.agents/skills/local");
    let text = "---\nname: local\ndescription: Local instructions\n---\nRead first.\n";
    write(directory.join("SKILL.md"), text);
    write(directory.join("resource.txt"), "keep me");
    let server = Server::start(temp.path(), &[]);
    let metadata = skill(&server.snapshot(), "local").clone();
    assert_eq!(metadata["removable"], true);
    let id = metadata["id"].clone();
    let revision = metadata["revision"].clone();
    for bad in [
        json!({"action":"delete","id":id,"revision":revision}),
        json!({"action":"delete","id":id,"confirm":true,"revision":revision}),
        json!({"action":"delete","id":id,"confirm":id,"revision":"stale"}),
        json!({"action":"delete","id":"../../outside","confirm":"../../outside","revision":revision}),
        json!({"action":"delete","id":id,"confirm":id,"revision":revision,"path":directory}),
    ] {
        rejected(server.call("POST", SKILLS, Some(bad)));
        assert_eq!(
            fs::read_to_string(directory.join("SKILL.md")).unwrap(),
            text
        );
    }
    write(directory.join("SKILL.md"), &format!("{text}Changed.\n"));
    rejected(server.call(
        "POST",
        SKILLS,
        Some(json!({"action":"delete","id":id,"confirm":id,"revision":revision})),
    ));
    let revision = skill(&server.snapshot(), "local")["revision"].clone();
    server.ok(
        "POST",
        SKILLS,
        Some(json!({"action":"delete","id":id,"confirm":id,"revision":revision})),
    );
    assert!(!directory.join("SKILL.md").exists());
    assert_eq!(
        fs::read_to_string(directory.join("resource.txt")).unwrap(),
        "keep me"
    );
    rejected(server.call(
        "POST",
        SKILLS,
        Some(json!({"action":"delete","id":id,"confirm":id,"revision":revision})),
    ));
    assert!(server.snapshot()["skills"].as_array().unwrap().is_empty());
}

#[test]
fn mcp_configuration_health_and_confirmed_removal_are_durable_and_passive() {
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("mcp-executed");
    let executable = temp.path().join("fake-mcp");
    write(
        &executable,
        &format!("#!/bin/sh\ntouch {}\nexit 1\n", marker.display()),
    );
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let server = Server::start(temp.path(), &[]);
    let original = json!({"id":"fixture","command":executable,"args":[],"enabled":true});
    rejected(server.call("PUT", MCP, Some(json!({"servers":[original]}))));
    let mut draft = original.clone();
    draft["enabled"] = json!(false);
    let disabled = server.ok("PUT", MCP, Some(json!({"servers":[draft]})));
    let configured = server.ok(
        "PUT",
        MCP,
        Some(json!({"servers":[original],"revision":disabled["revision"]})),
    );
    let revision = configured["revision"].clone();
    assert!(
        revision.as_str().is_some_and(|value| !value.is_empty()),
        "{configured}"
    );
    for path in [MCP, "/api/v1/desktop/mcp/health"] {
        let response = server.ok("GET", path, None);
        if path.ends_with("/health") {
            assert_eq!(response["executed"], false);
            assert_eq!(response["servers"][0]["id"], "fixture");
            assert_eq!(response["servers"][0]["status"], "blocked");
        }
    }
    assert!(
        !marker.exists(),
        "configuration and static health must never spawn code"
    );
    let config_path = temp.path().join("storage/mcp-servers.json");
    let old_bytes = fs::read(&config_path).unwrap();
    assert_eq!(
        fs::metadata(&config_path).unwrap().permissions().mode() & 0o077,
        0
    );
    for bad in [
        json!({"servers":[]}),
        json!({"servers":[],"revision":revision}),
        json!({"servers":[],"revision":revision,"confirmed_removals":["other"]}),
        json!({"servers":[],"revision":"stale","confirmed_removals":["fixture"]}),
        json!({"servers":[{"id":"../escape","command":"/usr/bin/true"}],"revision":revision}),
        json!({"servers":[{"id":"x","command":"relative"}],"revision":revision}),
        json!({"servers":[{"id":"x","command":"/usr/bin/true","env":{"TOKEN":"fake"}}],"revision":revision}),
        json!({"servers":[{"id":"x","command":"/usr/bin/true","args":["bad\u{0000}argument"]}],"revision":revision}),
        json!({"servers":[original,original],"revision":revision}),
    ] {
        rejected(server.call("PUT", MCP, Some(bad)));
        assert_eq!(fs::read(&config_path).unwrap(), old_bytes);
    }
    for bad in [
        json!({"revision":revision}),
        json!({"confirm":true,"revision":revision}),
        json!({"confirm":"other","revision":revision}),
        json!({"confirm":"fixture","revision":"stale"}),
        json!({"confirm":"fixture","revision":revision,"path":"/"}),
    ] {
        rejected(server.call("DELETE", "/api/v1/desktop/mcp/fixture", Some(bad)));
        assert_eq!(fs::read(&config_path).unwrap(), old_bytes);
    }
    // Even an explicit probe cannot launch an enabled server in an untrusted workspace.
    rejected(server.call(
        "POST",
        "/api/v1/desktop/mcp/test",
        Some(json!({"id":"fixture","confirm":"fixture","revision":revision})),
    ));
    rejected(server.call(
        "POST",
        "/api/v1/desktop/mcp/test",
        Some(json!({"id":"fixture","confirm":"fixture","revision":"stale"})),
    ));
    assert!(!marker.exists());
    let disabled = server.ok("PUT", MCP, Some(json!({"servers":[{"id":"fixture","command":executable,"enabled":false}],"revision":revision})));
    server.ok(
        "POST",
        "/api/v1/desktop/workspace",
        Some(json!({"trust":true})),
    );
    let health = server.ok("GET", "/api/v1/desktop/mcp/health", None);
    assert_eq!(health["executed"], false);
    assert_eq!(health["servers"][0]["status"], "disabled");
    rejected(server.call(
        "POST",
        "/api/v1/desktop/mcp/test",
        Some(json!({"id":"fixture","confirm":"fixture","revision":disabled["revision"]})),
    ));
    assert!(
        !marker.exists(),
        "disabled server must not launch even after workspace trust"
    );
    let revision = disabled["revision"].clone();
    server.ok(
        "DELETE",
        "/api/v1/desktop/mcp/fixture",
        Some(json!({"confirm":"fixture","revision":revision})),
    );
    assert!(
        server.ok("GET", MCP, None)["servers"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    drop(server);
    let server = Server::start(temp.path(), &[]);
    assert!(
        server.ok("GET", MCP, None)["servers"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!marker.exists());
}

#[test]
fn concurrent_plugin_install_and_mcp_updates_do_not_publish_partial_state() {
    let temp = tempfile::tempdir().unwrap();
    let source = source(temp.path());
    let server = Server::start(temp.path(), &[]);
    let barrier = Arc::new(Barrier::new(3));
    let mut threads = Vec::new();
    for _ in 0..2 {
        let barrier = barrier.clone();
        let source = source.clone();
        let port = server.port;
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            request(
                port,
                "POST",
                PLUGINS,
                Some(TOKEN),
                Some(json!({"action":"install","name":"same","source":source})),
            )
        }));
    }
    barrier.wait();
    let results: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert_eq!(
        results.iter().filter(|result| result.0 == 200).count(),
        1,
        "{results:?}"
    );
    assert_eq!(server.snapshot()["plugins"].as_array().unwrap().len(), 1);
    let package = temp.path().join("home/.accordcode/plugins/same");
    assert!(package.join("commands/check.md").is_file());
    assert!(package.join("skills/fixture/SKILL.md").is_file());
    assert!(package.join(".accordcode-disabled").is_dir());
    server.ok(
        "POST",
        PLUGINS,
        Some(json!({"action":"enable","name":"same"})),
    );
    let plugin_skill = skill(&server.snapshot(), "same:fixture").clone();
    assert_eq!(plugin_skill["removable"], false);
    rejected(server.call("POST", SKILLS, Some(json!({"action":"delete","id":plugin_skill["id"],"confirm":plugin_skill["id"],"revision":plugin_skill["revision"]}))));
    assert!(package.join("skills/fixture/SKILL.md").is_file());
    let initial = server.ok(
        "PUT",
        MCP,
        Some(json!({"servers":[{"id":"fixture","command":"/usr/bin/true","enabled":false}]})),
    );
    let barrier = Arc::new(Barrier::new(3));
    let mut threads = Vec::new();
    for arg in ["one", "two"] {
        let revision = initial["revision"].clone();
        let barrier = barrier.clone();
        let port = server.port;
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            request(port, "PUT", MCP, Some(TOKEN), Some(json!({"servers":[{"id":"fixture","command":"/usr/bin/true","args":[arg],"enabled":false}],"revision":revision})))
        }));
    }
    barrier.wait();
    let results: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert_eq!(
        results.iter().filter(|result| result.0 == 200).count(),
        1,
        "{results:?}"
    );
    let saved = server.ok("GET", MCP, None);
    assert_eq!(saved["servers"].as_array().unwrap().len(), 1);
    assert!(matches!(
        saved["servers"][0]["args"][0].as_str(),
        Some("one" | "two")
    ));
    drop(server);
    let server = Server::start(temp.path(), &[]);
    assert_eq!(server.ok("GET", MCP, None)["servers"], saved["servers"]);
    assert_eq!(server.snapshot()["plugins"].as_array().unwrap().len(), 1);
}

#[test]
fn all_extension_management_routes_require_owner_and_restricted_servers_cannot_mutate() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::start(temp.path(), &[]);
    let (status, pairing) = server.call("POST", "/api/v1/devices/pairing", Some(json!({})));
    assert_eq!(status, 201, "{pairing}");
    let (status, device) = request(
        server.port,
        "POST",
        "/api/v1/devices/pair",
        None,
        Some(json!({"name":"extension test","code":pairing["code"]})),
    );
    assert_eq!(status, 201, "{device}");
    let device_token = device["token"].as_str().unwrap();
    let routes = [
        ("GET", EXTENSIONS, None),
        (
            "POST",
            PLUGINS,
            Some(json!({"action":"catalog","source":"local"})),
        ),
        (
            "POST",
            SKILLS,
            Some(json!({"action":"delete","id":"x","confirm":"x","revision":"x"})),
        ),
        ("GET", MCP, None),
        ("PUT", MCP, Some(json!({"servers":[]}))),
        ("GET", "/api/v1/desktop/mcp/health", None),
        (
            "DELETE",
            "/api/v1/desktop/mcp/x",
            Some(json!({"confirm":"x","revision":"x"})),
        ),
        ("POST", "/api/v1/desktop/mcp/test", Some(json!({"id":"x"}))),
    ];
    for approved in [false, true] {
        if approved {
            server.ok(
                "POST",
                &format!(
                    "/api/v1/devices/{}/approve",
                    device["device_id"].as_str().unwrap()
                ),
                Some(json!({"allow_files":true})),
            );
        }
        for (method, path, body) in &routes {
            assert_eq!(
                request(server.port, method, path, None, body.clone()).0,
                401,
                "{method} {path}"
            );
            assert_eq!(
                request(server.port, method, path, Some(device_token), body.clone()).0,
                403,
                "{method} {path}"
            );
        }
    }
    drop(server);
    let source = source(temp.path());
    let server = Server::start(temp.path(), &["--sandbox", "read-only"]);
    server.ok("GET", EXTENSIONS, None);
    server.ok("GET", MCP, None);
    server.ok("GET", "/api/v1/desktop/mcp/health", None);
    for (method, path, body) in [
        (
            "POST",
            PLUGINS,
            json!({"action":"install","name":"blocked","source":source}),
        ),
        ("POST", PLUGINS, json!({"action":"enable","name":"blocked"})),
        (
            "POST",
            PLUGINS,
            json!({"action":"disable","name":"blocked"}),
        ),
        (
            "POST",
            PLUGINS,
            json!({"action":"uninstall","name":"blocked","confirm":"blocked","revision":"x"}),
        ),
        (
            "POST",
            SKILLS,
            json!({"action":"delete","id":"x","confirm":"x","revision":"x"}),
        ),
        (
            "PUT",
            MCP,
            json!({"servers":[{"id":"blocked","command":"/usr/bin/true"}]}),
        ),
        (
            "DELETE",
            "/api/v1/desktop/mcp/blocked",
            json!({"confirm":"blocked","revision":"x"}),
        ),
        ("POST", "/api/v1/desktop/mcp/test", json!({"id":"blocked"})),
    ] {
        rejected(server.call(method, path, Some(body)));
    }
    assert!(
        !temp
            .path()
            .join("home/.accordcode/plugins/blocked")
            .exists()
    );
    drop(server);
    let server = Server::start(temp.path(), &["--no-network"]);
    for body in [
        json!({"action":"browse","source":"github:fake/fixture"}),
        json!({"action":"install","name":"blocked","source":"npm:fake-fixture"}),
        json!({"action":"catalog","source":"github"}),
    ] {
        rejected(server.call("POST", PLUGINS, Some(body)));
    }
    rejected(server.call(
        "POST",
        "/api/v1/desktop/mcp/test",
        Some(json!({"id":"blocked"})),
    ));
}

#[test]
fn interrupted_plugin_transactions_recover_and_unsafe_storage_fails_closed() {
    let temp = tempfile::tempdir().unwrap();
    let source = source(temp.path());
    let plugins = temp.path().join("home/.accordcode/plugins");
    let staged = plugins.join(".accordcode-stage-a-b-c");
    let removed = plugins.join(".accordcode-removed-a-b-c");
    write(staged.join("commands/partial.md"), "never published");
    write(removed.join("commands/old.md"), "already removed");
    let unrelated = plugins.join(".accordcode-stage-keep");
    write(unrelated.join("keep.txt"), "unrelated");
    let server = Server::start(temp.path(), &[]);
    assert!(server.snapshot()["plugins"].as_array().unwrap().is_empty());
    install(&server, "recovered", &source);
    assert!(!staged.exists());
    assert!(!removed.exists());
    assert_eq!(
        fs::read_to_string(unrelated.join("keep.txt")).unwrap(),
        "unrelated"
    );
    let package = plugins.join("recovered");
    let revision = plugin(&server.snapshot(), "recovered")["revision"].clone();
    let outside = temp.path().join("outside.md");
    write(&outside, "untouched");
    symlink(&outside, package.join("commands/linked.md")).unwrap();
    rejected(server.call("POST", PLUGINS, Some(json!({"action":"uninstall","name":"recovered","confirm":"recovered","revision":revision}))));
    assert_eq!(fs::read_to_string(&outside).unwrap(), "untouched");
    assert!(package.join("commands/check.md").exists());
    fs::remove_file(package.join("commands/linked.md")).unwrap();
    let doc = json!({"servers":[{"id":"fixture","command":"/usr/bin/true","enabled":false}]});
    let configured = server.ok("PUT", MCP, Some(doc));
    let config_path = temp.path().join("storage/mcp-servers.json");
    fs::remove_file(&config_path).unwrap();
    symlink(&outside, &config_path).unwrap();
    rejected(server.call("GET", MCP, None));
    rejected(server.call("GET", "/api/v1/desktop/mcp/health", None));
    rejected(server.call("PUT", MCP, Some(json!({"servers":[],"revision":configured["revision"],"confirmed_removals":["fixture"]}))));
    assert_eq!(fs::read_to_string(&outside).unwrap(), "untouched");
    assert!(
        fs::symlink_metadata(&config_path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn skill_deletion_never_follows_a_replaced_symlink_or_hardlink() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("work/.accordcode/skills/local");
    let text = "---\nname: local\ndescription: Local instructions\n---\nRead first.\n";
    write(directory.join("SKILL.md"), text);
    let outside = temp.path().join("outside.md");
    write(&outside, text);
    let server = Server::start(temp.path(), &[]);
    let metadata = skill(&server.snapshot(), "local").clone();
    let deletion = json!({"action":"delete","id":metadata["id"],"confirm":metadata["id"],"revision":metadata["revision"]});
    fs::remove_file(directory.join("SKILL.md")).unwrap();
    symlink(&outside, directory.join("SKILL.md")).unwrap();
    rejected(server.call("POST", SKILLS, Some(deletion.clone())));
    assert!(
        fs::symlink_metadata(directory.join("SKILL.md"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    fs::remove_file(directory.join("SKILL.md")).unwrap();
    fs::hard_link(&outside, directory.join("SKILL.md")).unwrap();
    rejected(server.call("POST", SKILLS, Some(deletion)));
    assert_eq!(fs::read_to_string(&outside).unwrap(), text);
    assert!(directory.join("SKILL.md").is_file());
}

#[test]
fn every_standalone_skill_root_supports_safe_concurrent_deletion() {
    let temp = tempfile::tempdir().unwrap();
    let directories = [
        "home/.agents/skills/user-agents",
        "home/.accordcode/skills/user-accordcode",
        "work/.agents/skills/project-agents",
        "work/.accordcode/skills/project-accordcode",
    ];
    for directory in directories {
        let name = directory.rsplit('/').next().unwrap();
        write(
            temp.path().join(directory).join("SKILL.md"),
            &format!("---\nname: {name}\ndescription: fixture\n---\nbody\n"),
        );
    }
    let server = Server::start(temp.path(), &[]);
    assert_eq!(server.snapshot()["skills"].as_array().unwrap().len(), 4);
    for directory in directories {
        let name = directory.rsplit('/').next().unwrap();
        let metadata = skill(&server.snapshot(), name).clone();
        assert_eq!(
            metadata["scope"],
            if directory.starts_with("work/") {
                "workspace"
            } else {
                "user"
            }
        );
        assert_eq!(metadata["removable"], true);
        let barrier = Arc::new(Barrier::new(3));
        let mut threads = Vec::new();
        for _ in 0..2 {
            let barrier = barrier.clone();
            let port = server.port;
            let metadata = metadata.clone();
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                request(port, "POST", SKILLS, Some(TOKEN), Some(json!({"action":"delete","id":metadata["id"],"confirm":metadata["id"],"revision":metadata["revision"]})))
            }));
        }
        barrier.wait();
        let results: Vec<_> = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        assert_eq!(
            results.iter().filter(|result| result.0 == 200).count(),
            1,
            "{name}: {results:?}"
        );
        assert!(!temp.path().join(directory).join("SKILL.md").exists());
    }
    drop(server);
    let server = Server::start(temp.path(), &[]);
    assert!(server.snapshot()["skills"].as_array().unwrap().is_empty());
}

#[test]
#[ignore = "requires Linux Bubblewrap with working nested namespaces and Python 3"]
fn explicit_mcp_probe_lists_tools_only_after_owner_request() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("work/mcp_fixture.py");
    let marker = temp.path().join("work/explicitly-executed");
    write(
        &script,
        r#"
import json, pathlib, sys
pathlib.Path(sys.argv[1]).write_text("explicit probe")
def read(): return json.loads(sys.stdin.readline())
def send(id, result): print(json.dumps(dict(jsonrpc="2.0", id=id, result=result)), flush=True)
request = read()
assert request["method"] == "initialize"
send(request["id"], {"protocolVersion":"2025-03-26", "capabilities":{"tools":{}}})
assert read()["method"] == "notifications/initialized"
request = read()
assert request["method"] == "tools/list"
send(request["id"], {"tools":[{"name":"fixture", "inputSchema":{"type":"object"}}]})
"#,
    );
    let server = Server::start(temp.path(), &[]);
    server.ok(
        "POST",
        "/api/v1/desktop/workspace",
        Some(json!({"trust":true})),
    );
    let draft=server.ok("PUT", MCP, Some(json!({"servers":[{"id":"fixture","command":"/usr/bin/python3","args":[script,marker],"enabled":false}]})));
    server.ok("PUT", MCP, Some(json!({"servers":[{"id":"fixture","command":"/usr/bin/python3","args":[script,marker],"enabled":true}],"revision":draft["revision"]})));
    let health = server.ok("GET", "/api/v1/desktop/mcp/health", None);
    assert_eq!(health["executed"], false);
    assert_eq!(health["servers"][0]["status"], "ready");
    assert!(!marker.exists());
    rejected(server.call(
        "POST",
        "/api/v1/desktop/mcp/test",
        Some(json!({"id":"fixture","confirm":"fixture","revision":"stale"})),
    ));
    assert!(!marker.exists());
    let result = server.ok(
        "POST",
        "/api/v1/desktop/mcp/test",
        Some(json!({"id":"fixture","confirm":"fixture","revision":health["revision"]})),
    );
    assert_eq!(result["id"], "fixture");
    assert_eq!(result["tools"][0]["name"], "fixture");
    assert_eq!(fs::read_to_string(marker).unwrap(), "explicit probe");
}
