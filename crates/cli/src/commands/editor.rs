//! Only owner-local Markdown enumerated below can be opened by the desktop.
use super::{installed_plugins, plugin_subdir, plugins, valid_component};
use accordcode_domain::{AccordError, Result};
use nix::{
    fcntl::{OFlag, openat, renameat},
    sys::stat::Mode,
    unistd::{UnlinkatFlags, unlinkat},
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

fn items(home: &Path) -> Vec<Value> {
    let mut list = Vec::new();
    let mut scan = |base: &Path, origin: &str, plugin: Option<&str>| {
        for kind in ["skill", "command"] {
            let Some(root) = plugin_subdir(base, &format!("{kind}s")) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(root) else {
                continue;
            };
            for entry in entries.flatten().take(512) {
                let Ok(filename) = entry.file_name().into_string() else {
                    continue;
                };
                let (name, path) = if kind == "skill" {
                    if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                        continue;
                    }
                    (filename.as_str(), entry.path().join("SKILL.md"))
                } else {
                    let Some(stem) = filename.strip_suffix(".md") else {
                        continue;
                    };
                    (stem, entry.path())
                };
                if !valid_component(name)
                    || !fs::symlink_metadata(&path)
                        .is_ok_and(|m| m.is_file() && m.nlink() == 1 && m.len() <= limit(kind))
                {
                    continue;
                }
                let Ok(id) = path.strip_prefix(home) else {
                    continue;
                };
                list.push(json!({"id":id,"name":name,"kind":kind,"origin":origin,"plugin":plugin}));
            }
        }
    };
    for (name, path) in installed_plugins(home) {
        scan(&path, "AccordCode", Some(&name))
    }
    for (dir, origin) in [
        (".accordcode", "AccordCode"),
        (".agents", "Agents"),
        (".claude", "Claude Code"),
        (".codex", "Codex"),
    ] {
        if let Some(base) = plugin_subdir(home, dir) {
            scan(&base, origin, None)
        }
    }
    list.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    list
}

fn limit(kind: &str) -> u64 {
    if kind == "skill" {
        128 * 1024
    } else {
        32 * 1024
    }
}

fn open(dir: &File, name: &str, flags: OFlag) -> io::Result<File> {
    Ok(openat(
        dir,
        name,
        flags | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
        Mode::from_bits_truncate(0o600),
    )?
    .into())
}

fn read(dir: &File, name: &str, max: u64) -> io::Result<String> {
    let file = open(dir, name, OFlag::O_RDONLY)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut text = String::new();
    file.take(max + 1).read_to_string(&mut text)?;
    if text.len() as u64 > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

pub(crate) fn handle(home: &Path, body: Value) -> Result<Value> {
    let bad = || AccordError::invalid("Unknown Markdown document or action");
    let field = |key: &str| body[key].as_str().ok_or_else(bad);
    let action = field("action")?;
    let list = items(home);
    if action == "list" {
        return Ok(json!({"items":list}));
    }
    let id = field("id")?;
    let item = list.iter().find(|it| it["id"] == id).ok_or_else(bad)?;
    let kind = item["kind"].as_str().ok_or_else(bad)?;
    let _plugin_lock = (action == "save" && item["plugin"].is_string())
        .then(|| plugins::lifecycle_lock(home))
        .transpose()
        .map_err(|_| AccordError::invalid("Plugins are busy. Refresh and retry."))?;
    // Pin each directory so replacing an ancestor with a symlink cannot redirect a write.
    let mut parts = id.split('/');
    let name = parts.next_back().ok_or_else(bad)?;
    let mut dir = File::open(home).map_err(|_| bad())?;
    for part in parts {
        dir = open(&dir, part, OFlag::O_DIRECTORY).map_err(|_| bad())?;
    }
    let dir = nix::fcntl::Flock::lock(dir, nix::fcntl::FlockArg::LockExclusiveNonblock)
        .map_err(|_| AccordError::invalid("Markdown is busy. Refresh and retry."))?;
    let current = || read(&dir, name, limit(kind)).map_err(|_| bad());
    if action == "read" {
        return Ok(json!({"content":current()?}));
    }
    if action != "save" {
        return Err(bad());
    }
    let original = field("original")?;
    let content = field("content")?;
    if content.trim().is_empty() || content.contains('\0') || content.len() as u64 > limit(kind) {
        return Err(AccordError::invalid("Empty, binary or oversized Markdown"));
    }
    if kind == "skill" && crate::skills::metadata(content).is_none() {
        return Err(AccordError::invalid(
            "Keep SKILL.md front matter with a valid name and description",
        ));
    }
    if let Some(plugin) = item["plugin"].as_str()
        && plugins::enabled(&home.join(".accordcode/plugins").join(plugin))
    {
        return Err(AccordError::invalid("Disable the plugin before saving"));
    }
    // An exclusive sibling also serializes concurrent saves from other windows.
    let temp = format!(".{name}.accordcode-edit");
    let mut file = open(
        &dir,
        &temp,
        OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_WRONLY,
    )
    .map_err(|_| AccordError::invalid("Editor busy or folder not writable"))?;
    let save = || AccordError::invalid("Could not save Markdown");
    let result = (|| {
        file.write_all(content.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|_| save())?;
        if current()? != original {
            return Err(AccordError::invalid(
                "Document changed. Reopen before saving.",
            ));
        }
        renameat(&*dir, temp.as_str(), &*dir, name).map_err(|_| save())?;
        Ok(json!({"content":content}))
    })();
    if result.is_err() {
        let _ = unlinkat(&*dir, temp.as_str(), UnlinkatFlags::NoRemoveDir);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    #[test]
    fn editor_guards() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let original = "---\nname: test\ndescription: Check\n---\nInitial";
        let content = format!("{original} change");
        for root in [
            ".claude",
            ".codex",
            ".agents",
            ".accordcode",
            ".accordcode/plugins/demo",
        ] {
            let id = format!("{root}/skills/test/SKILL.md");
            let path = home.join(&id);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, original).unwrap();
            assert_eq!(
                handle(home, json!({"action":"read","id":id})).unwrap()["content"],
                original
            );
            let request = json!({"action":"save","id":id,"original":original,"content":content});
            if root.ends_with("demo") {
                assert!(handle(home, request.clone()).is_err());
                fs::write(home.join(root).join(".accordcode-disabled"), "").unwrap();
            }
            assert!(handle(home, request.clone()).is_ok());
            assert!(handle(home, request).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), content);
        }
        let root = home.join(".accordcode/plugins/demo/commands");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("cmd.md"), "original").unwrap();
        let id = ".accordcode/plugins/demo/commands/cmd.md";
        handle(
            home,
            json!({"action":"save","id":id,"original":"original","content":"after"}),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(root.join("cmd.md")).unwrap(), "after");
        fs::write(home.join("private"), "private").unwrap();
        symlink(home.join("private"), root.join("bad.md")).unwrap();
        symlink(&root, home.join(".agents/commands")).unwrap();
        fs::hard_link(home.join("private"), root.join("hard.md")).unwrap();
        for id in [
            "../private",
            ".agents/commands/cmd.md",
            ".accordcode/plugins/demo/commands/bad.md",
            ".accordcode/plugins/demo/commands/hard.md",
        ] {
            assert!(handle(home, json!({"action":"read","id":id})).is_err());
        }
        assert_eq!(
            handle(home, json!({"action":"list"})).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            6
        );
    }
}
