//! Read-only Git workspace details for the native desktop. No remote calls,
//! executable hooks, arbitrary command arguments or environment overrides.
use std::{path::Path, process::Stdio, time::Duration};

use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use super::runner::Platform;

const MAX_OUTPUT: u64 = 1024 * 1024;

async fn git(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = tokio::process::Command::new("/usr/bin/git");
    cmd.current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn().ok()?;
    let output = child.stdout.take()?;
    let result = tokio::time::timeout(Duration::from_secs(3), async {
        let mut bytes = Vec::new();
        output
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() as u64 > MAX_OUTPUT {
            return None;
        }
        child.wait().await.ok()?.success().then_some(bytes)
    })
    .await
    .ok()
    .flatten();
    if result.is_none() {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    result
}

fn stats(bytes: &[u8]) -> (u64, u64) {
    let mut added = 0u64;
    let mut deleted = 0u64;
    for line in bytes.split(|&byte| byte == b'\n') {
        let mut fields = line.splitn(3, |&byte| byte == b'\t');
        let a = fields
            .next()
            .and_then(|v| std::str::from_utf8(v).ok())
            .and_then(|v| v.parse::<u64>().ok());
        let d = fields
            .next()
            .and_then(|v| std::str::from_utf8(v).ok())
            .and_then(|v| v.parse::<u64>().ok());
        if let (Some(a), Some(d), Some(_)) = (a, d, fields.next()) {
            added = added.saturating_add(a);
            deleted = deleted.saturating_add(d);
        }
    }
    (added, deleted)
}

async fn details(cwd: &Path) -> Option<Value> {
    let status = git(
        cwd,
        &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
    )
    .await?;
    let branch = match git(cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await {
        Some(bytes) => String::from_utf8(bytes).ok()?.trim().to_owned(),
        None => {
            let hash = git(cwd, &["rev-parse", "--short", "HEAD"]).await?;
            format!("detached {}", String::from_utf8(hash).ok()?.trim())
        }
    };
    if branch.len() > 1024 || branch.chars().any(char::is_control) {
        return None;
    }
    let diff = git(
        cwd,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--numstat",
            "HEAD",
            "--",
        ],
    )
    .await;
    let counts = diff.as_deref().map(stats);
    Some(json!({
        "branch":branch, "dirty":!status.is_empty(),
        "additions":counts.map(|v| v.0), "deletions":counts.map(|v| v.1)
    }))
}

pub async fn get(platform: &Platform) -> accordcode_domain::Result<Value> {
    let trusted = platform.load_config()?.is_directory_trusted(&platform.cwd);
    let sandbox = match platform.config.access.sandbox {
        Some(crate::tools::Sandbox::ReadOnly) => "read-only",
        Some(crate::tools::Sandbox::WorkspaceWrite) => "workspace-write",
        None => "none",
    };
    Ok(json!({
        "workspace": platform.cwd,
        "trusted": trusted,
        "sandbox": sandbox,
        "no_network": platform.config.access.no_network,
        "full_access": platform.config.access.full_access,
        "git": details(&platform.cwd).await
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_stats_ignore_binary_and_malformed_rows() {
        assert_eq!(
            stats(b"2\t1\ta.txt\n-\t-\tb.bin\n4\t3\tc.txt\ninvalid\n"),
            (6, 4)
        );
    }

    #[tokio::test]
    async fn real_git_workspace_without_changes_to_repo() {
        let tmp = tempfile::tempdir().unwrap();
        if !std::path::Path::new("/usr/bin/git").is_file() {
            return;
        }
        let initialized = std::process::Command::new("/usr/bin/git")
            .arg("init")
            .arg("-b")
            .arg("accord-fixture")
            .arg(tmp.path())
            .output()
            .unwrap();
        assert!(initialized.status.success());
        std::fs::write(tmp.path().join("sample.txt"), "test\n").unwrap();
        let before = std::fs::read(tmp.path().join("sample.txt")).unwrap();
        let data = details(tmp.path()).await.unwrap();
        assert_eq!(data["branch"], "accord-fixture");
        assert_eq!(data["dirty"], true);
        assert_eq!(
            std::fs::read(tmp.path().join("sample.txt")).unwrap(),
            before
        );
    }
}
