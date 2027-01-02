//! A tiny, fail-closed classifier for routine shell inspections.
//! These commands are executed directly in a read-only, networkless namespace.
//! This is an allowlist, not a heuristic for whether arbitrary shell is safe.
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub(crate) struct RoutineCommand {
    pub(crate) program: &'static str,
    pub(crate) args: Vec<String>,
    pub(crate) timeout_ms: u64,
}

fn sensitive_component(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".config"
            | ".accordcode"
            | ".github"
            | ".gitlab"
            | ".netrc"
            | ".npmrc"
            | ".pki"
            | ".local"
            | ".cache"
            | ".kube"
            | ".docker"
            | ".password-store"
            | "credentials"
            | "secrets"
            | "credentials.json"
            | "auth.json"
            | "secrets.json"
            | "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
    ) || name.starts_with(".env")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.ends_with(".p12")
        || name.ends_with(".pfx")
        || name.ends_with(".jks")
        || name.ends_with(".keystore")
}

/// Find an existing, canonical, ordinary local directory owned by the current
/// UID, without trusting arbitrary model-supplied roots or secret ancestors.
pub(crate) fn absolute_owned_root(raw: &str) -> Option<PathBuf> {
    use std::path::Component;
    let absolute = Path::new(raw);
    if !absolute.is_absolute() {
        return None;
    }
    for part in absolute.components() {
        match part {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name)
                if !sensitive_component(&name.to_str()?.to_ascii_lowercase()) => {}
            _ => return None,
        }
    }
    for base in absolute.ancestors() {
        if !crate::tools::safe_workspace(base) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(base) else {
            continue;
        };
        if meta.is_dir()
            && !meta.file_type().is_symlink()
            && meta.uid() == nix::unistd::geteuid().as_raw()
            && base.canonicalize().ok()?.as_path() == base
            && workspace_path(base, raw).is_some()
        {
            return Some(base.to_path_buf());
        }
    }
    None
}

pub(crate) fn workspace_path(root: &Path, raw: &str) -> Option<PathBuf> {
    use std::path::Component;
    let root = root.canonicalize().ok()?;
    if !crate::tools::safe_workspace(&root) {
        return None;
    }
    let path = Path::new(raw);
    let relative = if path.is_absolute() {
        path.strip_prefix(&root).ok()?
    } else {
        path
    };
    let mut target = root;
    for part in relative.components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(part) => {
                let name = part.to_str()?.to_ascii_lowercase();
                if sensitive_component(&name) {
                    return None;
                }
                target.push(part);
                match fs::symlink_metadata(&target) {
                    Ok(meta)
                        if meta.file_type().is_symlink()
                            || (meta.is_file() && meta.nlink() > 1) =>
                    {
                        return None;
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return None,
                }
            }
            _ => return None,
        }
    }
    Some(target)
}

/// Literal words only. No shell substitution, aliases, globs, operators,
/// command separators, redirection, assignment, comments or escapes.
/// Spaces in a quoted filename are supported, but no interpolation.
fn words(command: &str) -> Option<Vec<String>> {
    if command.is_empty() || command.len() > 4096 {
        return None;
    }
    let mut out = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    let mut started = false;
    for c in command.chars() {
        if c.is_control() && c != '\t' {
            return None;
        }
        if matches!(
            c,
            '$' | '`'
                | '\\'
                | ';'
                | '|'
                | '&'
                | '<'
                | '>'
                | '*'
                | '?'
                | '['
                | ']'
                | '{'
                | '}'
                | '('
                | ')'
                | '#'
                | '!'
                | '~'
        ) {
            return None;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                token.push(c);
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                started = true;
            }
            ' ' | '\t' => {
                if started {
                    if token.is_empty() {
                        return None;
                    }
                    out.push(std::mem::take(&mut token));
                    started = false;
                }
            }
            _ => {
                started = true;
                token.push(c);
            }
        }
        if out.len() > 32 {
            return None;
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        if token.is_empty() {
            return None;
        }
        out.push(token);
    }
    (!out.is_empty() && out.len() <= 32).then_some(out)
}

fn path(root: &Path, raw: &str, directory_ok: bool) -> Option<String> {
    let path = workspace_path(root, raw)?;
    let meta = fs::symlink_metadata(&path).ok()?;
    if !(meta.is_file() || directory_ok && meta.is_dir()) {
        return None;
    }
    if path.canonicalize().ok()? != path {
        return None;
    }
    Some(path.to_str()?.to_owned())
}

fn short_flags(s: &str, allowed: &str) -> bool {
    s.starts_with('-') && s.len() > 1 && s[1..].chars().all(|c| allowed.contains(c))
}
fn bounded_number(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<u32>().is_ok_and(|v| v <= 100_000)
}

/// Rebase only literal inspection commands with all file operands absolute.
/// No relative target can silently change meaning when Auto expands home scope.
pub(crate) fn classify_absolute_inspection(home: &Path, input: &Value) -> Option<RoutineCommand> {
    let parts = words(input["command"].as_str()?)?;
    let (program, rest) = parts.split_first()?;
    let name = program
        .strip_prefix("/usr/bin/")
        .or_else(|| program.strip_prefix("/bin/"))
        .unwrap_or(program);
    if !matches!(name, "ls" | "cat" | "head" | "tail" | "wc" | "stat")
        || !rest.iter().any(|word| Path::new(word).is_absolute())
        || !rest.iter().all(|word| {
            Path::new(word).is_absolute() || word.starts_with('-') || bounded_number(word)
        })
    {
        return None;
    }
    classify(home, input)
}

pub(crate) fn classify(root: &Path, input: &Value) -> Option<RoutineCommand> {
    if input.as_object()?.keys().any(|k| {
        !matches!(
            k.as_str(),
            "command" | "timeout_ms" | "tty" | "background" | "interactive" | "request_approval"
        )
    }) || input["request_approval"] == true
        || !["background", "interactive"]
            .iter()
            .all(|k| input.get(*k).is_none() || input[*k] == false)
        || root.canonicalize().ok()?.as_path() != root
        || !crate::tools::safe_workspace(root)
    {
        return None;
    }
    let words = words(input["command"].as_str()?)?;
    let (name, rest) = words.split_first()?;
    let name = name
        .strip_prefix("/usr/bin/")
        .or_else(|| name.strip_prefix("/bin/"))
        .unwrap_or(name);
    let timeout_ms = match input.get("timeout_ms") {
        Some(v) => v.as_u64()?.min(30_000),
        None => 10_000,
    };
    if timeout_ms < 100 {
        return None;
    }
    let mut args = Vec::new();
    let program = match name {
        "pwd" if rest.is_empty() => "/usr/bin/pwd",
        "ls" | "cat" | "head" | "tail" | "wc" | "stat" => {
            let directory_ok = matches!(name, "ls" | "stat");
            let mut opts = true;
            let mut paths = Vec::new();
            let mut iter = rest.iter();
            while let Some(word) = iter.next() {
                if opts && word == "--" {
                    opts = false;
                    continue;
                }
                if opts && word.starts_with('-') {
                    let allowed = match name {
                        "ls" => "lAa1hdF",
                        "cat" => "nbsET",
                        "wc" => "lwcLm",
                        _ => "",
                    };
                    if short_flags(word, allowed) {
                        args.push(word.clone());
                    } else if matches!(name, "head" | "tail")
                        && matches!(word.as_str(), "-n" | "-c")
                    {
                        let amount = iter.next()?;
                        if !bounded_number(amount) {
                            return None;
                        }
                        args.extend([word.clone(), amount.clone()]);
                    } else if matches!(name, "head" | "tail") && bounded_number(&word[1..]) {
                        args.push(word.clone());
                    } else {
                        return None;
                    }
                } else {
                    opts = false;
                    paths.push(path(root, word, directory_ok)?);
                }
            }
            if paths.is_empty() {
                if name == "ls" {
                    paths.push(root.to_str()?.to_owned());
                } else {
                    return None;
                }
            }
            args.push("--".into());
            args.extend(paths);
            match name {
                "ls" => "/usr/bin/ls",
                "cat" => "/usr/bin/cat",
                "head" => "/usr/bin/head",
                "tail" => "/usr/bin/tail",
                "wc" => "/usr/bin/wc",
                "stat" => "/usr/bin/stat",
                _ => unreachable!(),
            }
        }
        "git" if !rest.is_empty() => {
            // Fixed read-only flags disable local external diff drivers,
            // text conversion, optional locks and configured fsmonitor hooks.
            args.extend(
                [
                    "--no-pager",
                    "--no-optional-locks",
                    "-c",
                    "core.fsmonitor=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "core.untrackedCache=false",
                ]
                .map(str::to_owned),
            );
            match rest[0].as_str() {
                "status" => {
                    args.extend(["status", "--ignore-submodules=all"].map(str::to_owned));
                    for word in &rest[1..] {
                        if !matches!(
                            word.as_str(),
                            "--short" | "-s" | "--branch" | "-b" | "--porcelain" | "--porcelain=v1"
                        ) {
                            return None;
                        }
                        args.push(word.clone());
                    }
                }
                "diff" => {
                    args.extend(
                        [
                            "diff",
                            "--no-ext-diff",
                            "--no-textconv",
                            "--ignore-submodules=all",
                        ]
                        .map(str::to_owned),
                    );
                    for word in &rest[1..] {
                        if !matches!(
                            word.as_str(),
                            "--stat" | "--name-only" | "--name-status" | "--cached" | "--staged"
                        ) {
                            return None;
                        }
                        args.push(word.clone());
                    }
                    // Without a summary flag diff could return secrets from a
                    // changed file. A full diff still requires approval.
                    if !args
                        .iter()
                        .any(|w| matches!(w.as_str(), "--stat" | "--name-only" | "--name-status"))
                    {
                        return None;
                    }
                }
                _ => return None,
            }
            "/usr/bin/git"
        }
        _ => return None,
    };
    Some(RoutineCommand {
        program,
        args,
        timeout_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_direct_literal_inspections_in_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::write(root.join("file name"), "hello").unwrap();
        fs::write(root.join(".env"), "mock secret").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", root.join("escape")).unwrap();
        for cmd in [
            "pwd",
            "ls -la",
            "cat 'file name'",
            "wc -l 'file name'",
            "head -n 10 'file name'",
            "git status --short",
            "git diff --stat",
        ] {
            assert!(classify(&root, &json!({"command":cmd})).is_some(), "{cmd}");
        }
        for cmd in [
            "ls; rm file",
            "ls && pwd",
            "ls > file",
            "ls -R",
            "cat /etc/passwd",
            "cat .env",
            "cat escape",
            "cat ../file",
            "cat --help",
            "cat $(whoami)",
            "echo foo",
            "git diff",
            "git reset --hard",
            "git -c core.fsmonitor=x status",
            "git status --ignored",
            "head -n 999999 'file name'",
            "tail -f 'file name'",
            "python3 -c 'print(1)'",
            "curl https://example.invalid",
            "sudo id",
            "ls *",
            "ls\npwd",
        ] {
            assert!(classify(&root, &json!({"command":cmd})).is_none(), "{cmd}");
        }
        assert!(classify(&root, &json!({"command":"pwd","interactive":true})).is_none());
        assert!(classify(&root, &json!({"command":"pwd","background":true})).is_none());
    }
}

/// Cargo build/test commands may execute project code, so unlike inspections
/// they must run in a disposable, offline workspace overlay. This parser does
/// not authorize arbitrary shell. The optional tail/PIPESTATUS form is rebuilt
/// from verified arguments rather than evaluated as user-supplied Bash.
#[derive(Clone, Debug)]
pub(crate) struct RoutineBuild {
    pub(crate) args: Vec<String>,
    pub(crate) tail: Option<u32>,
    pub(crate) report_exit: bool,
}

/// Auto shell safety comes from the disposable process/filesystem boundary,
/// not a list of command names. Preserve full Bash syntax, including pipelines,
/// compound commands, substitutions and here-documents. Approval is necessary
/// only for a different (host-impacting or interactive) execution boundary.
pub(crate) fn isolated_shell_request(input: &Value) -> bool {
    input.as_object().is_some_and(|fields| {
        fields.keys().all(|k| {
            matches!(
                k.as_str(),
                "command"
                    | "timeout_ms"
                    | "tty"
                    | "background"
                    | "interactive"
                    | "request_approval"
            )
        }) && ["background", "interactive", "tty", "request_approval"]
            .iter()
            .all(|k| input.get(*k).is_none() || input[*k].is_boolean())
            && input["request_approval"] != true
            && input["interactive"] != true
            && input["command"].as_str().is_some_and(|cmd| {
                !cmd.trim().is_empty()
                    && cmd.len() <= 65_536
                    && !crate::tools::requests_privilege_escalation(cmd)
            })
    })
}

/// The old Cargo-specific parser is only a best-effort output-format
/// optimization; it no longer participates in permission decisions.
pub(crate) fn classify_build(root: &Path, input: &Value) -> Option<RoutineBuild> {
    if input.as_object()?.keys().any(|k| {
        !matches!(
            k.as_str(),
            "command" | "timeout_ms" | "tty" | "background" | "interactive" | "request_approval"
        )
    }) || input["request_approval"] == true
        || input["interactive"] == true
        || !["background", "interactive", "tty"]
            .iter()
            .all(|k| input.get(*k).is_none() || input[*k].is_boolean())
        || root.canonicalize().ok()?.as_path() != root
        || !crate::tools::safe_workspace(root)
        || workspace_path(root, "Cargo.toml").is_none_or(|p| !p.is_file())
    {
        return None;
    }
    let raw = input["command"].as_str()?.trim();
    let (main, tail, report_exit) = if let Some((main, suffix)) = raw.split_once("2>&1 | tail ") {
        let suffix = suffix.trim();
        let (count, report) = match suffix.split_once(';') {
            Some((count, status)) if status.trim() == r#"echo "EXIT:${PIPESTATUS[0]}""# => {
                (count.trim(), true)
            }
            Some(_) => return None,
            None => (suffix, false),
        };
        let digits = count
            .strip_prefix("-n ")
            .or_else(|| count.strip_prefix('-'))?;
        if !bounded_number(digits) {
            return None;
        }
        let count = digits.parse::<u32>().ok()?;
        if count == 0 || count > 1000 {
            return None;
        }
        (main.trim(), Some(count), report)
    } else {
        (raw, None, false)
    };
    let list = words(main)?;
    let (program, rest) = list.split_first()?;
    if program != "cargo" && program != "/usr/bin/cargo" {
        return None;
    }
    let (subcommand, flags) = rest.split_first()?;
    if !matches!(subcommand.as_str(), "test" | "check" | "build" | "clippy") {
        return None;
    }
    let mut args = vec![subcommand.clone(), "--offline".into()];
    let mut iter = flags.iter();
    let safe_value = |v: &str| {
        !v.is_empty()
            && v.len() <= 160
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b','))
    };
    while let Some(flag) = iter.next() {
        if flag == "--offline" {
            continue;
        }
        if matches!(
            flag.as_str(),
            "--locked"
                | "--frozen"
                | "--quiet"
                | "-q"
                | "--workspace"
                | "--all-targets"
                | "--all-features"
                | "--no-default-features"
                | "--lib"
                | "--bins"
                | "--tests"
                | "--doc"
                | "--release"
                | "--no-run"
                | "--examples"
                | "--benches"
        ) {
            args.push(flag.clone());
        } else if matches!(
            flag.as_str(),
            "-p" | "--package" | "--test" | "--bin" | "--example" | "--features" | "-F"
        ) {
            let value = iter.next()?;
            if !safe_value(value) || value.starts_with('-') {
                return None;
            }
            args.extend([flag.clone(), value.clone()]);
        } else if flag == "--" && subcommand == "test" {
            args.push(flag.clone());
            for value in iter {
                if !matches!(
                    value.as_str(),
                    "--nocapture" | "--show-output" | "--ignored" | "--include-ignored" | "--exact"
                ) && !value
                    .strip_prefix("--test-threads=")
                    .is_some_and(bounded_number)
                    && (!safe_value(value) || value.starts_with('-'))
                {
                    return None;
                }
                args.push(value.clone());
            }
            break;
        } else if subcommand == "test" && safe_value(flag) && !flag.starts_with('-') {
            args.push(flag.clone());
        } else {
            return None;
        }
    }
    Some(RoutineBuild {
        args,
        tail,
        report_exit,
    })
}

#[cfg(test)]
mod build_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_owned_non_system_directory_roots_expand() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        fs::create_dir(base.join("repo")).unwrap();
        fs::create_dir(base.join(".ssh")).unwrap();
        fs::write(base.join("repo/file"), "fixture").unwrap();
        fs::write(base.join(".ssh/private"), "fixture").unwrap();
        assert_eq!(
            absolute_owned_root(base.join("repo/file").to_str().unwrap()),
            Some(base.join("repo"))
        );
        assert!(absolute_owned_root(base.join(".ssh/private").to_str().unwrap()).is_none());
        assert!(absolute_owned_root("/etc/passwd").is_none());
        assert!(absolute_owned_root("/proc/self/environ").is_none());
    }

    #[test]
    fn generic_isolated_shell_is_shape_checked_not_command_allowlisted() {
        for cmd in [
            "ls target/debug/deps 2>/dev/null | head; echo ---; cargo test --locked --no-run",
            "echo hi && python3 -c 'print(1)'",
            "find src -type f | xargs wc -l",
            "python3 - <<'PY'\nprint('fixture')\nPY",
            "rm -rf project",
            "cargo test --locked 2>&1 | tail -25; echo \"EXIT:${PIPESTATUS[0]}\"",
        ] {
            assert!(
                isolated_shell_request(&json!({"command":cmd,"background":true})),
                "{cmd}"
            );
        }
        for request in [
            json!({"command":"sudo id"}),
            json!({"command":"bash -c 'sudo true'"}),
            json!({"command":"ls","request_approval":true}),
            json!({"command":"ls","interactive":true}),
            json!({"command":"ls","job_id":12}),
            json!({"command":""}),
        ] {
            assert!(!isolated_shell_request(&request), "{request}");
        }
    }

    #[test]
    fn exact_background_cargo_test_with_tail_and_status() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();
        let parsed = classify_build(
            &root,
            &json!({
                "background":true,
                "command":r#"cargo test --locked 2>&1 | tail -25; echo "EXIT:${PIPESTATUS[0]}""#
            }),
        )
        .unwrap();
        assert_eq!(parsed.args, ["test", "--offline", "--locked"]);
        assert_eq!(parsed.tail, Some(25));
        assert!(parsed.report_exit);
        for bad in [
            "cargo test; rm -rf .",
            "cargo test --config foo",
            "cargo test --target-dir /home",
            "cargo test 2>&1 | tail -25; curl example.com",
            "cargo test 2>&1 | tail -25; echo $(id)",
            "cargo test && git push",
            "CARGO_HOME=/tmp cargo test",
            "cargo test -- --test-threads=1; rm x",
            "cargo clean",
            "cargo install foo",
            "cargo test --manifest-path ../Cargo.toml",
        ] {
            assert!(
                classify_build(&root, &json!({"command":bad})).is_none(),
                "{bad}"
            );
        }
    }
}
