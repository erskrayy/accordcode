use std::{fs, path::Path, process::Command};

fn cli(root: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_accordcode"))
        .env_clear()
        .env("HOME", root)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(root)
        .args(args)
        .arg("--storage")
        .arg(root.join("profile"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn task_help_lists_public_operations_without_creating_storage() {
    let tmp = tempfile::tempdir().unwrap();
    for flag in ["--help", "-h"] {
        let text = cli(tmp.path(), &["tasks", flag]);
        for op in [
            "list",
            "logs ID",
            "attach ID",
            "queue ID TEXT",
            "stop ID",
            "resume ID",
            "clean",
        ] {
            assert!(text.contains(op), "missing {op}: {text}");
        }
        assert!(!text.contains("__resume"));
        assert!(!tmp.path().join("profile").exists());
    }
}

#[test]
fn retry_without_a_connection_keeps_prompt_workspace_and_log() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cwd = root.join("workspace");
    fs::create_dir(&cwd).unwrap();
    let id = cli(
        root,
        &[
            "--cwd",
            "workspace",
            "--bg",
            "retry this",
            "--sandbox",
            "read-only",
            "--no-network",
            "--allowed-tools",
            "grep",
        ],
    );
    let task = root.join("profile/tasks").join(&id);
    let state = || {
        serde_json::from_slice::<serde_json::Value>(&fs::read(task.join("state")).unwrap()).unwrap()
    };
    let wait = || {
        for _ in 0..200 {
            if state()["status"] == "failed"
                && fs::File::open(task.join("alive"))
                    .unwrap()
                    .try_lock()
                    .is_ok()
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!("worker did not finish: {}", state());
    };
    wait();
    let first = state();
    assert_eq!(first["current"], "retry this");
    assert_eq!(first["launch"]["cwd"], cwd.to_str().unwrap());
    assert_eq!(first["launch"]["access"]["no_network"], true);
    assert_eq!(first["launch"]["access"]["sandbox"], "ReadOnly");
    assert_eq!(first["launch"]["tools"], serde_json::json!(["grep"]));
    let log = fs::read(task.join("log")).unwrap();
    assert!(!log.is_empty());
    assert_eq!(cli(root, &["tasks", "resume", &id]), id);
    wait();
    let appended = fs::read(task.join("log")).unwrap();
    assert!(appended.starts_with(&log) && appended.len() > log.len());
    assert_eq!(state(), first);
    assert_eq!(cli(root, &["tasks", "clean"]), "Removed 1 completed tasks");
    assert!(!task.exists());
}
