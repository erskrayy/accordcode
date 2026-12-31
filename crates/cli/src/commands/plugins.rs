use std::{
    collections::BTreeMap,
    fs,
    io::{self, Error, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use super::{component_dirs, installed_plugins, plugin_body, plugin_subdir, valid_component};
use accordcode_domain::{AccordError, Result};
use serde_json::{Value, json};

pub(crate) mod marketplace;
mod remote;

const HELP: &str = "/plugins browse <source> · /plugins install <name> <source>\n/plugins enable <name> · /plugins disable <name>\nSources: folder · github:owner/repo[@ref] · npm:package[@version]";
const DISABLED: &str = ".accordcode-disabled";

pub async fn handle_plugins(cwd: &Path, args: &str) -> Result<String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| AccordError::invalid("Plugins require an absolute HOME"))?;
    run(&home, cwd, args)
        .await
        .map_err(|e| AccordError::invalid(format!("Plugins: {e}")))
}

pub(super) fn enabled(package: &Path) -> bool {
    fs::symlink_metadata(package.join(DISABLED)).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

/// Structured metadata only. A failed package scan must not return filesystem
/// diagnostics or the Markdown bodies.
pub(crate) fn desktop_plugin_list(home: &Path) -> Vec<Value> {
    installed_plugins(home)
        .into_iter()
        .map(|(name, path)| {
            let active = enabled(&path);
            let summary =
                installed_summary(&name, path).unwrap_or_else(|_| "Metadata unavailable".into());
            json!({"name": name, "enabled": active, "summary": summary})
        })
        .collect()
}

/// Same vetted Markdown importer as the terminal. Desktop imports are disabled
/// until the user explicitly enables them. The caller supplies a trusted
/// workspace and an owner-approved, strictly structured action.
pub(crate) async fn desktop_plugin_action(
    home: &Path,
    cwd: &Path,
    action: &str,
    name: Option<&str>,
    source: Option<&str>,
) -> Result<String> {
    let invalid = || AccordError::invalid("Specify a valid plugin name and source for this action");
    let outcome = match action {
        "enable" | "disable" if source.is_none() => {
            let id = name
                .filter(|n| n.len() <= 128 && valid_component(n))
                .ok_or_else(invalid)?;
            run(home, cwd, &format!("{action} {id}")).await
        }
        "browse" | "install" => {
            let id = if action == "install" {
                name.filter(|n| n.len() <= 128 && valid_component(n))
                    .ok_or_else(invalid)?
            } else if name.is_none() {
                ""
            } else {
                return Err(invalid());
            };
            let source = source
                .filter(|s| {
                    !s.trim().is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control)
                })
                .ok_or_else(invalid)?;
            if !id.is_empty() && installed_plugins(home).iter().any(|(n, _)| n == id) {
                return Err(AccordError::invalid("Plugin already exists"));
            }
            match remote::parse(source) {
                Ok(Some(remote)) => match remote.download().await {
                    Ok((stage, pinned)) => {
                        from_folder(home, id, stage.path().to_owned(), "", false)
                            .await
                            .map(|result| format!("{pinned}\n{result}"))
                    }
                    Err(error) => Err(error),
                },
                Ok(None) => {
                    let root = source
                        .strip_prefix("~/")
                        .map_or_else(|| cwd.join(source), |v| home.join(v));
                    from_folder(home, id, root, "", false).await
                }
                Err(error) => Err(error),
            }
        }
        _ => return Err(invalid()),
    };
    outcome.map_err(|_| {
        AccordError::invalid(
            "Plugin action failed. Check the name, source and Markdown compatibility.",
        )
    })
}

fn split(text: &str) -> (&str, &str) {
    text.trim()
        .split_once(char::is_whitespace)
        .map_or((text.trim(), ""), |(a, b)| (a, b.trim()))
}

async fn run(home: &Path, cwd: &Path, args: &str) -> io::Result<String> {
    let (action, rest) = split(args);
    match action {
        "" | "list" if rest.is_empty() => {
            let mut rows = vec!["Local plugins · Markdown only".to_owned()];
            for (name, path) in installed_plugins(home) {
                let state = if enabled(&path) {
                    "enabled"
                } else {
                    "disabled"
                };
                let info = installed_summary(&name, path).unwrap_or_else(|e| e.to_string());
                rows.push(format!("{name} · {state} · {info}"));
            }
            if rows.len() == 1 {
                rows.push("No plugins installed.".into());
            }
            rows.push(HELP.into());
            Ok(rows.join("\n"))
        }
        "enable" | "disable" if valid_component(rest) => {
            let (_, path) = installed_plugins(home)
                .into_iter()
                .find(|(name, _)| name == rest)
                .ok_or_else(|| Error::other("Plugin not found. Use /plugins to list packages."))?;
            if action == "disable" && enabled(&path) {
                fs::create_dir(path.join(DISABLED))?;
            } else if action == "enable" && !enabled(&path) {
                fs::remove_dir(path.join(DISABLED))?;
            }
            Ok(format!("{rest} {action}d"))
        }
        "browse" | "install" => {
            let (name, folder) = if action == "browse" {
                ("", rest)
            } else {
                split(rest)
            };
            let (folder, filter) = if action == "browse" {
                folder.rsplit_once(" --filter ").unwrap_or((folder, ""))
            } else {
                (folder, "")
            };
            if folder.is_empty() || (action == "install" && !valid_component(name)) {
                return Err(Error::other(HELP));
            }
            if !name.is_empty() && installed_plugins(home).iter().any(|(id, _)| id == name) {
                return Err(Error::other(
                    "Plugin already exists. Choose a different name.",
                ));
            }
            if let Some(remote) = remote::parse(folder)? {
                let (stage, pinned) = remote.download().await?;
                let result = from_folder(home, name, stage.path().to_owned(), filter, true).await?;
                return Ok(format!("{pinned}\n{result}"));
            }
            let root = folder
                .strip_prefix("~/")
                .map_or_else(|| cwd.join(folder), |v| home.join(v));
            from_folder(home, name, root, filter, true).await
        }
        _ => Err(Error::other(HELP)),
    }
}

#[derive(Clone, PartialEq)]
enum Entry {
    Local(Source),
    External {
        spec: String,
        selection: Option<Value>,
    },
}
type Catalog = BTreeMap<String, Option<Entry>>;

async fn from_folder(
    home: &Path,
    name: &str,
    root: PathBuf,
    filter: &str,
    activate: bool,
) -> io::Result<String> {
    if !fs::symlink_metadata(&root)?.is_dir() {
        return Err(Error::other(
            "Expected a local plugin or marketplace directory",
        ));
    }
    let mut catalog = catalog(&root)?;
    if name.is_empty() {
        if !filter.is_empty() {
            let filter = filter.trim().to_ascii_lowercase();
            let entries = catalog
                .as_mut()
                .ok_or_else(|| Error::other("Filters require a marketplace"))?;
            entries.retain(|id, _| id.to_ascii_lowercase().contains(&filter));
            if entries.is_empty() {
                return Ok("No matching plugins.".into());
            }
        }
        return tokio::task::spawn_blocking(move || browse(root, catalog))
            .await
            .map_err(|_| Error::other("Plugin browsing interrupted"))?;
    }
    let entry = match catalog {
        None => Entry::Local(Source::package(root)),
        Some(mut entries) => entries
            .remove(name)
            .flatten()
            .ok_or_else(|| Error::other("No installable entry with that name"))?,
    };
    match entry {
        Entry::Local(source) => install(home, name, &source, activate),
        Entry::External { spec, selection } => {
            // Resolve just this entry. Nested catalogs cannot trigger more downloads.
            let remote = remote::parse(&spec)?.ok_or_else(|| Error::other("Invalid source"))?;
            let (stage, pinned) = remote.download().await?;
            let source = Source {
                root: stage.path().to_owned(),
                selection,
            };
            let result = install(home, name, &source, activate)?;
            Ok(format!("{pinned}\n{result}"))
        }
    }
}

fn browse(root: PathBuf, catalog: Option<Catalog>) -> io::Result<String> {
    let mut rows = vec!["Compatible Markdown".to_owned()];
    if let Some(entries) = catalog {
        if entries.len() > 20 {
            rows.push(format!(
                "{} packages · narrow the list with --filter <name>",
                entries.len()
            ));
        }
        for (id, source) in entries {
            let status = match source {
                Some(Entry::Local(path)) => summary(&path).unwrap_or_else(|e| e.to_string()),
                Some(Entry::External { spec, .. }) => format!("external · /plugins browse {spec}"),
                None => "unavailable (restricted or unsupported source)".to_owned(),
            };
            rows.push(format!("{id} · {status}"));
        }
    } else {
        rows.push(summary(&Source::package(root))?);
    }
    rows.push("Review instructions before /plugins install <name> <source>".into());
    Ok(rows.join("\n"))
}

fn installed_summary(name: &str, path: PathBuf) -> io::Result<String> {
    let files = snapshot(&Source::package(path))?;
    if files.is_empty() {
        return Ok("no compatible Markdown components".to_owned());
    }
    let mut items = files
        .keys()
        .take(8)
        .filter_map(|file| {
            let stem = file.file_stem()?.to_str()?;
            Some(if file.starts_with("commands") {
                format!("/{name}:{stem}")
            } else if file.starts_with("agents") {
                format!("/agent {name}:{stem}")
            } else {
                let skill = file.parent()?.file_name()?.to_str()?;
                format!("/skill {name}:{skill}")
            })
        })
        .collect::<Vec<_>>();
    if files.len() > items.len() {
        items.push(format!("+{} more", files.len() - items.len()));
    }
    Ok(items.join("  "))
}

const KINDS: [&str; 3] = ["commands", "agents", "skills"];

#[derive(Clone, PartialEq)]
struct Source {
    root: PathBuf,
    selection: Option<Value>,
}

impl Source {
    fn package(root: PathBuf) -> Self {
        Self {
            root,
            selection: None,
        }
    }

    // Some catalogs partition a single checkout among several plugins.
    // Once an entry lists components, never fall back to scanning its siblings.
    fn paths(&self, kind: &str) -> Vec<PathBuf> {
        let Some(entry) = &self.selection else {
            return component_dirs(&self.root, kind);
        };
        let field = &entry[kind];
        let values = field
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(field));
        values
            .iter()
            .filter_map(|value| {
                let relative = value
                    .as_str()
                    .filter(|s| s.starts_with("./") && s.len() <= 512)?;
                if let Some(dir) = plugin_subdir(&self.root, relative) {
                    return Some(dir);
                }
                if kind == "skills" || !relative.ends_with(".md") {
                    return None;
                }
                let path = Path::new(relative);
                let dir = match path.parent()?.to_str()? {
                    "." => self.root.clone(),
                    parent => plugin_subdir(&self.root, parent)?,
                };
                Some(dir.join(path.file_name()?))
            })
            .collect()
    }
}

// Keep unavailable entries distinct from a standalone package, including empty catalogs.
fn catalog(root: &Path) -> io::Result<Option<Catalog>> {
    let mut result = None;
    for dir in [".claude-plugin", ".agents/plugins"] {
        let Some(dir) = plugin_subdir(root, dir) else {
            continue;
        };
        let file = dir.join("marketplace.json");
        if !file.try_exists()? && !file.is_symlink() {
            continue;
        }
        let text = read_text(&file, 1024 * 1024)?
            .ok_or_else(|| Error::other("Expected a regular marketplace.json up to 1 MiB"))?;
        let data: Value = serde_json::from_str(&text)?;
        let entries = data["plugins"]
            .as_array()
            .filter(|v| v.len() <= 512)
            .ok_or_else(|| Error::other("Expected a marketplace with up to 512 plugins"))?;
        let out = result.get_or_insert_with(BTreeMap::new);
        for entry in entries {
            let Some(name) = entry["name"]
                .as_str()
                .filter(|s| valid_component(s) && s.len() <= 255)
            else {
                continue;
            };
            let path = catalog_entry(root, entry);
            // A dual-layout repo may list the same package in both catalogs.
            let previous = out.entry(name.to_owned()).or_insert_with(|| path.clone());
            if *previous != path {
                *previous = None;
            }
        }
    }
    Ok(result)
}

fn catalog_entry(root: &Path, entry: &Value) -> Option<Entry> {
    if entry["policy"]["installation"] == "NOT_AVAILABLE"
        || KINDS
            .iter()
            .any(|k| entry[k].as_array().is_some_and(|paths| paths.len() > 256))
    {
        return None;
    }
    let selection = KINDS
        .iter()
        .any(|k| entry.get(k).is_some())
        .then(|| entry.clone());
    let source = &entry["source"];
    let relative = match source {
        Value::String(path) => path.as_str(),
        Value::Object(_) if source["source"] == "local" => source["path"].as_str()?,
        _ => {
            return Some(Entry::External {
                spec: remote::catalog_source(source)?,
                selection,
            });
        }
    };
    if !relative.starts_with("./") || relative.len() > 512 {
        return None;
    }
    let root = if relative == "./" {
        root.to_owned()
    } else {
        plugin_subdir(root, relative)?
    };
    Some(Entry::Local(Source { root, selection }))
}

fn read_text(path: &Path, limit: u64) -> io::Result<Option<String>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.is_file() || meta.len() > limit {
        return Ok(None);
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_string(&mut text)?;
    Ok((text.len() as u64 <= limit).then_some(text))
}

// Flatten only components understood by the loader. Never copy a package tree.
fn snapshot(source: &Source) -> io::Result<BTreeMap<PathBuf, String>> {
    let mut files = BTreeMap::new();
    let mut bytes = 0;
    for kind in KINDS {
        for dir in source.paths(kind) {
            let paths = if source.selection.is_some()
                && ((kind == "skills" && fs::symlink_metadata(dir.join("SKILL.md")).is_ok())
                    || (kind != "skills" && !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())))
            {
                vec![dir]
            } else {
                let mut paths = fs::read_dir(dir)?
                    .take(513)
                    .map(|entry| entry.map(|e| e.path()))
                    .collect::<io::Result<Vec<_>>>()?;
                if paths.len() > 512 {
                    return Err(Error::other("Component directory exceeds 512 entries"));
                }
                paths.sort();
                paths
            };
            for path in paths {
                let (target, text) = if kind == "skills" {
                    if !fs::symlink_metadata(&path)?.is_dir() {
                        continue;
                    }
                    let Some(skill) = skill_file(&path)? else {
                        continue;
                    };
                    skill
                } else {
                    let Some(name) = path.file_name().and_then(|f| f.to_str()) else {
                        continue;
                    };
                    if !name.strip_suffix(".md").is_some_and(valid_component) {
                        continue;
                    }
                    let Some(text) = read_text(&path, 32 * 1024)? else {
                        continue;
                    };
                    if plugin_body(&text, true).trim().is_empty() {
                        continue;
                    }
                    (Path::new(kind).join(name), text)
                };
                if let std::collections::btree_map::Entry::Vacant(slot) = files.entry(target) {
                    bytes += text.len();
                    slot.insert(text);
                    if files.len() > 256 || bytes > 2 * 1024 * 1024 {
                        return Err(Error::other("Plugin exceeds 256 Markdown files or 2 MiB"));
                    }
                }
            }
        }
    }
    Ok(files)
}

fn skill_file(dir: &Path) -> io::Result<Option<(PathBuf, String)>> {
    let Some(text) = read_text(&dir.join("SKILL.md"), 128 * 1024)? else {
        return Ok(None);
    };
    Ok(crate::skills::metadata(&text)
        .map(|(name, _, _)| (Path::new("skills").join(name).join("SKILL.md"), text)))
}

fn import_files(source: &Source) -> io::Result<BTreeMap<PathBuf, String>> {
    let mut files = snapshot(source)?;
    if files.is_empty()
        && source.selection.is_none()
        && let Some((path, text)) = skill_file(&source.root)?
    {
        files.insert(path, text);
    }
    Ok(files)
}

fn summary(source: &Source) -> io::Result<String> {
    let files = import_files(source)?;
    if files.is_empty() {
        return Ok("no compatible Markdown components".into());
    }
    let counts = ["command", "agent", "skill"]
        .into_iter()
        .filter_map(|kind| {
            let dir = format!("{kind}s");
            let n = files.keys().filter(|path| path.starts_with(&dir)).count();
            (n > 0).then(|| format!("{n} {kind}{}", if n == 1 { "" } else { "s" }))
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let mut preview = files
        .keys()
        .take(6)
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join(", ");
    if files.len() > 6 {
        preview.push_str(&format!(", +{} more", files.len() - 6));
    }
    Ok(format!("{counts}\n  {preview}"))
}

fn install(home: &Path, name: &str, source: &Source, activate: bool) -> io::Result<String> {
    let files = import_files(source)?;
    if files.is_empty() {
        return Err(Error::other("No compatible Markdown components to install"));
    }
    let mut dir = home.to_owned();
    for part in [".accordcode", "plugins"] {
        dir.push(part);
        match fs::create_dir(&dir) {
            Err(e)
                if e.kind() == ErrorKind::AlreadyExists && fs::symlink_metadata(&dir)?.is_dir() => {
            }
            other => other?,
        }
    }
    if fs::read_dir(&dir)?.take(128).count() >= 128 {
        return Err(Error::other("Plugin directory limit reached (128 entries)"));
    }
    let package = dir.join(name);
    fs::create_dir(&package).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => Error::other("Plugin already exists. Choose a different name."),
        _ => e,
    })?;
    // Incomplete writes must never register instructions.
    fs::create_dir(package.join(DISABLED))?;
    for (relative, text) in &files {
        let path = package.join(relative);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::File::create_new(path)?.write_all(text.as_bytes())?;
    }
    if activate {
        fs::remove_dir(package.join(DISABLED))?;
    }
    Ok(format!(
        "Installed {name} · Markdown only · {}",
        if activate { "enabled" } else { "disabled" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{canonical, custom_command_names, custom_prompt, profile_task};

    #[tokio::test]
    async fn marketplace_install_and_toggle_are_shared_by_all_consumers() {
        let home = std::env::temp_dir().join(format!("accord-market-{}", std::process::id()));
        let root = home.join("test market");
        let pkg = root.join("plugins/demo");
        for dir in [
            ".claude-plugin",
            ".agents/plugins",
            "plugins/demo/.opencode/commands",
            "plugins/demo/agents",
            "plugins/demo/skills/skill",
            "plugins/demo/hooks",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(
            root.join(".claude-plugin/marketplace.json"),
            r#"{"plugins":[
            {"name":"demo","source":"./plugins/demo"},
            {"name":"remote","source":{"source":"github","repo":"someone/example"}}
        ]}"#,
        )
        .unwrap();
        fs::write(
            root.join(".agents/plugins/marketplace.json"),
            r#"{"plugins":[
            {"name":"codex","source":{"source":"local","path":"./plugins/demo"}}
        ]}"#,
        )
        .unwrap();
        let command = pkg.join(".opencode/commands/check.md");
        fs::write(&command, "---\nmodel: other\n---\nCheck $ARGUMENTS").unwrap();
        fs::write(pkg.join("agents/help.md"), "Use a read-only profile").unwrap();
        fs::write(
            pkg.join("skills/skill/SKILL.md"),
            "---\nname: read\ndescription: read only\n---\nInstructions",
        )
        .unwrap();
        fs::write(pkg.join("hooks/ignored.js"), "ignored").unwrap();
        let cmd = |args| run(&home, &home, args);
        assert_eq!(canonical("/plugins"), Some("/plugins"));
        let listing = cmd("browse test market").await.unwrap();
        assert!(listing.contains("demo · 1 command · 1 agent · 1 skill"));
        let filtered = cmd("browse test market --filter DEM").await.unwrap();
        assert!(filtered.contains("demo ·") && !filtered.contains("remote ·"));
        assert!(filtered.contains("commands/check.md"));
        assert_eq!(
            cmd("browse test market --filter missing").await.unwrap(),
            "No matching plugins."
        );
        assert!(
            listing.contains("remote · external · /plugins browse github:someone/example@HEAD")
        );
        assert!(!home.join(".accordcode").exists());
        cmd("install demo test market").await.unwrap();
        cmd("install codex ~/test market").await.unwrap();
        fs::write(command, "Changed upstream").unwrap();
        assert!(run(&home, &home, "install demo test market").await.is_err());
        assert!(!home.join(".accordcode/plugins/demo/hooks").exists());
        let prompt = |s| custom_prompt(&home, &home, s).unwrap();
        assert_eq!(prompt("/demo:check src").as_deref(), Some("Check src"));
        assert!(profile_task(Some(&home), "demo:help src").is_ok());
        assert!(prompt("/skill demo:read").is_some());
        cmd("disable demo").await.unwrap();
        assert!(cmd("").await.unwrap().contains("demo · disabled"));
        assert_eq!(custom_command_names(&home, &home), ["/codex:check"]);
        assert!(prompt("/demo:check").is_none());
        assert!(profile_task(Some(&home), "demo:help src").is_err());
        assert!(custom_prompt(&home, &home, "/skill demo:read").is_err());
        cmd("enable demo").await.unwrap();
        assert_eq!(prompt("/demo:check again").as_deref(), Some("Check again"));
        assert!(profile_task(Some(&home), "demo:help src").is_ok());
        assert!(prompt("/skill demo:read").is_some());
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn plugin_import_rejects_escapes_ambiguous_names_and_executable_only_packages() {
        use std::os::unix::fs::symlink;
        let home = std::env::temp_dir().join(format!("accord-bad-market-{}", std::process::id()));
        let root = home.join("market");
        for dir in [
            "market/.claude-plugin",
            "market/one/commands",
            "market/two",
            "outside/commands",
        ] {
            fs::create_dir_all(home.join(dir)).unwrap();
        }
        fs::write(home.join("outside/commands/a.md"), "outside").unwrap();
        symlink(home.join("outside"), root.join("link")).unwrap();
        symlink(
            home.join("outside/commands/a.md"),
            root.join("one/commands/a.md"),
        )
        .unwrap();
        fs::write(root.join("one/index.ts"), "ignored").unwrap();
        fs::write(
            root.join(".claude-plugin/marketplace.json"),
            r#"{"plugins":[
            {"name":"parent","source":"./../outside"},
            {"name":"link","source":"./link"},
            {"name":"conflict","source":"./one"},
            {"name":"conflict","source":"./two"},
            {"name":"external","source":{"source":"github","path":"./one"}}
        ]}"#,
        )
        .unwrap();
        let entries = catalog(&root).unwrap().unwrap();
        assert_eq!(entries.len(), 4);
        assert!(entries.values().all(Option::is_none));
        for args in [
            "install missing market",
            "install link market",
            "install js market/one",
            "install ../escape outside",
            "disable ../outside",
        ] {
            assert!(run(&home, &home, args).await.is_err(), "{args}");
        }
        assert!(!home.join(".accordcode").exists());
        symlink(home.join("outside"), home.join(".accordcode")).unwrap();
        assert!(run(&home, &home, "install safe outside").await.is_err());
        assert!(!home.join("outside/plugins").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn shared_marketplace_root_only_imports_selected_components() {
        let home = std::env::temp_dir().join(format!("accord-scoped-{}", std::process::id()));
        let market = home.join("repo");
        for dir in [".claude-plugin", "commands", "skills/read", "skills/other"] {
            fs::create_dir_all(market.join(dir)).unwrap();
        }
        for name in ["read", "other"] {
            fs::write(
                market.join(format!("skills/{name}/SKILL.md")),
                format!("---\nname: {name}\ndescription: Test\n---\nText"),
            )
            .unwrap();
            fs::write(market.join(format!("commands/{name}.md")), "Prompt").unwrap();
        }
        fs::write(market.join(".claude-plugin/marketplace.json"), r#"{"plugins":[
            {"name":"group","source":"./","strict":false,"skills":["./skills/read"],"commands":"./commands/read.md"},
            {"name":"escape","source":"./","skills":["./../repo/skills/other"]},
            {"name":"empty","source":"./","skills":[]}
        ]}"#).unwrap();
        run(&home, &home, "install group repo").await.unwrap();
        assert_eq!(custom_command_names(&home, &home), ["/group:read"]);
        let skills = crate::skills::discover(&home, &home);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "group:read");
        assert!(run(&home, &home, "install escape repo").await.is_err());
        assert!(run(&home, &home, "install empty repo").await.is_err());
        run(&home, &home, "install single repo/skills/other")
            .await
            .unwrap();
        assert!(custom_prompt(&home, &home, "/skill single:other").is_ok());
        fs::remove_dir_all(home).unwrap();
    }
}
