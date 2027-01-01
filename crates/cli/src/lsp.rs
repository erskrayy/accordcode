//! One read-only, offline language-server process per request.
use crate::{Cancellation, tools::safe_workspace};
use reqwest::Url;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    process::Command,
};

pub fn server() -> Option<PathBuf> {
    std::env::var_os("ACCORDCODE_LSP")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file())
}

pub async fn query(root: &Path, input: &Value, cancel: &Cancellation) -> Result<String, String> {
    if cancel.is_cancelled() {
        return Err("LSP cancelled".into());
    }
    let exe = server().ok_or("Set ACCORDCODE_LSP to an absolute stdio server path")?;
    tokio::select! {
        result=tokio::time::timeout(Duration::from_secs(5),request(root,input,&exe))=>result.map_err(|_|"Language server timed out")?.map_err(|e|e.to_string()),
        ()=async {while !cancel.is_cancelled(){tokio::time::sleep(Duration::from_millis(50)).await;}}=>Err("LSP cancelled".into()),
    }
}

async fn send(out: &mut (impl AsyncWrite + Unpin), mut msg: Value) -> io::Result<()> {
    msg["jsonrpc"] = json!("2.0");
    let body = msg.to_string();
    out.write_all(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes())
        .await?;
    out.flush().await
}

async fn receive(stream: &mut BufReader<impl AsyncRead + Unpin>) -> io::Result<Value> {
    let invalid = || io::Error::other("Invalid or oversized LSP frame");
    let mut len = None;
    let mut headers = (&mut *stream).take(4096);
    loop {
        let mut line = String::new();
        if headers.read_line(&mut line).await? == 0 {
            return Err(invalid());
        }
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("Content-Length")
        {
            if len.is_some() {
                return Err(invalid());
            }
            len = Some(value.trim().parse::<usize>().map_err(|_| invalid())?);
        }
    }
    let mut body = vec![0; len.filter(|n| *n <= 1024 * 1024).ok_or_else(invalid)?];
    stream.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map_err(|_| invalid())
}

fn summary(root: &Path, items: &Value, diagnostics: bool) -> String {
    let mut lines = Vec::new();
    let values = items
        .as_array()
        .map_or(std::slice::from_ref(items), Vec::as_slice);
    for item in values {
        if lines.len() == 8 {
            break;
        }
        let range = item.get("range").unwrap_or(&item["targetSelectionRange"]);
        let Some(line) = range["start"]["line"].as_u64() else {
            continue;
        };
        let col = range["start"]["character"].as_u64().unwrap_or(0);
        let pos = format!("{}:{}", line.saturating_add(1), col.saturating_add(1));
        let text = if diagnostics {
            format!("{pos} {}", item["message"].as_str().unwrap_or_default())
        } else {
            let Some(path) = item
                .get("uri")
                .unwrap_or(&item["targetUri"])
                .as_str()
                .and_then(|s| Url::parse(s).ok())
                .and_then(|u| u.to_file_path().ok())
                .and_then(|p| p.canonicalize().ok())
            else {
                continue;
            };
            let Ok(path) = path.strip_prefix(root) else {
                continue;
            };
            format!("{}:{pos}", path.display())
        };
        lines.push(
            text.chars()
                .filter(|c| !c.is_control())
                .take(240)
                .collect::<String>(),
        );
    }
    lines.join("\n")
}

async fn request(root: &Path, input: &Value, exe: &Path) -> io::Result<String> {
    let invalid =
        || io::Error::other("Expected a workspace source file and valid LSP action/position");
    if crate::tools::requests_privilege_escalation(&exe.canonicalize()?.to_string_lossy()) {
        return Err(io::Error::other("Privilege escalation prohibited"));
    }
    let path = root
        .join(input["path"].as_str().ok_or_else(invalid)?)
        .canonicalize()?;
    if !safe_workspace(root)
        || !path.starts_with(root)
        || !path.is_file()
        || path.metadata()?.len() > 1024 * 1024
    {
        return Err(invalid());
    }
    let action = input["action"].as_str().ok_or_else(invalid)?;
    let position = |key: &str| {
        input[key]
            .as_u64()
            .and_then(|v| v.checked_sub(1))
            .ok_or_else(invalid)
    };
    let uri = Url::from_file_path(&path)
        .map_err(|_| invalid())?
        .to_string();
    let root_uri = Url::from_directory_path(root)
        .map_err(|_| invalid())?
        .to_string();
    let mut params = json!({"textDocument":{"uri":uri}});
    match action {
        "definition" | "references" => {
            params["position"] = json!({"line":position("line")?,"character":position("column")?});
            if action == "references" {
                params["context"] = json!({"includeDeclaration":true});
            }
        }
        "diagnostics" => (),
        _ => return Err(invalid()),
    }
    let language = match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
    {
        "rs" => "rust",
        "py" => "python",
        "ts" => "typescript",
        "js" => "javascript",
        other => other,
    };
    let text = std::fs::read_to_string(&path)?;
    let mut command = Command::new("/usr/bin/bwrap");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/tmp")
        .env("LANG", "C.UTF-8");
    for dir in ["/usr", "/lib", "/lib64", "/bin", "/etc/ld.so.cache"] {
        command.args(["--ro-bind-try", dir, dir]);
    }
    let mut child = command
        .args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--tmpfs",
            "/tmp",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--ro-bind",
        ])
        .arg(root)
        .arg(root)
        .arg("--ro-bind")
        .arg(exe)
        .args(["/server", "--chdir"])
        .arg(root)
        .args(["--", "/server"])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut out = child.stdin.take().unwrap();
    let mut stream = BufReader::new(child.stdout.take().unwrap());
    send(&mut out,json!({"id":1,"method":"initialize","params":{"processId":null,"rootUri":root_uri,"capabilities":{}}})).await?;
    let mut initialized = false;
    for _ in 0..128 {
        let msg = receive(&mut stream).await?;
        if msg["jsonrpc"] != "2.0" || (msg.get("result").is_some() && msg.get("error").is_some()) {
            return Err(io::Error::other("Invalid LSP response"));
        }
        if msg.get("method").is_some() && msg.get("id").is_some() {
            send(&mut out,json!({"id":msg["id"],"error":{"code":-32601,"message":"Unsupported client request"}})).await?;
        } else if msg["id"] == 1 && !initialized {
            if !msg["result"].is_object() {
                return Err(io::Error::other("LSP initialization failed"));
            }
            initialized = true;
            send(&mut out, json!({"method":"initialized","params":{}})).await?;
            send(&mut out,json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":language,"version":1,"text":text}}})).await?;
            if action != "diagnostics" {
                send(
                    &mut out,
                    json!({"id":2,"method":format!("textDocument/{action}"),"params":params}),
                )
                .await?;
            }
        } else if initialized
            && action == "diagnostics"
            && msg["method"] == "textDocument/publishDiagnostics"
            && msg["params"]["uri"] == uri
        {
            return Ok(summary(root, &msg["params"]["diagnostics"], true));
        } else if initialized && msg["id"] == 2 && action != "diagnostics" {
            if msg.get("error").is_some() {
                return Err(io::Error::other("LSP navigation failed"));
            }
            return Ok(summary(root, &msg["result"], false));
        }
    }
    Err(io::Error::other("Too many LSP messages"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn lsp_rejects_oversized_frames() {
        let mut duplicate =
            BufReader::new(&b"Content-Length: 9\r\nContent-Length: 2\r\n\r\n{}"[..]);
        assert!(receive(&mut duplicate).await.is_err());
        let mut input = BufReader::new(&b"Content-Length: 100000000\r\n\r\n"[..]);
        assert!(
            receive(&mut input)
                .await
                .unwrap_err()
                .to_string()
                .contains("oversized")
        );
    }

    #[tokio::test]
    async fn lsp_local_stdio_roundtrip() {
        use std::os::unix::fs::PermissionsExt;
        if !Path::new("/usr/bin/bwrap").exists() || !Path::new("/usr/bin/python3").exists() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let exe = root.join("mock");
        std::fs::write(root.join("test.rs"), "let a = 1;").unwrap();
        std::fs::write(&exe,r#"#!/usr/bin/python3
import sys,json
def get():
    length=int(sys.stdin.buffer.readline().split(b':')[1])
    sys.stdin.buffer.readline()
    return json.loads(sys.stdin.buffer.read(length))
def send(data):
    payload=json.dumps(dict(jsonrpc='2.0',**data)).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n'%len(payload)+payload)
    sys.stdout.buffer.flush()
assert get()['method']=='initialize'
send(dict(id=1,result=dict(capabilities={})))
assert get()['method']=='initialized'
uri=get()['params']['textDocument']['uri']
r=dict(start=dict(line=2,character=3))
send(dict(method='textDocument/publishDiagnostics',params=dict(uri=uri,diagnostics=[dict(range=r,message='x'*500)]*20)))
req=get()
assert req['params']['position']==dict(line=0,character=2)
loc=dict(uri=uri,range=r)
send(dict(id=2,result=loc if req['method']=='textDocument/definition' else [loc,dict(uri='file:///etc/passwd',range=r)]))
"#).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        for action in ["diagnostics", "definition", "references"] {
            let input = json!({"action":action,"path":"test.rs","line":1,"column":3});
            let text = tokio::time::timeout(Duration::from_secs(5), request(root, &input, &exe))
                .await
                .unwrap()
                .unwrap();
            if action == "diagnostics" {
                assert_eq!(text.lines().count(), 8);
                assert!(text.len() <= 1927);
            } else {
                assert_eq!(text, "test.rs:3:4");
            }
        }
    }
}
