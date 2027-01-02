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
                if matches!(
                    name.as_str(),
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
                {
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
            "command" | "timeout_ms" | "tty" | "background" | "interactive"
        )
    }) || !["background", "interactive"]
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
