use super::*;

pub(crate) async fn desktop_catalog(home: PathBuf, source: &str) -> Result<Value> {
    let repo = match source {
        "claude" => "anthropics/claude-plugins-official",
        "codex" => "openai/plugins",
        "skills" => "openai/skills",
        "local" => {
            return tokio::task::spawn_blocking(move || local(&home))
                .await
                .map_err(|_| AccordError::invalid("Local catalog interrupted"));
        }
        _ => return Err(AccordError::invalid("Unknown plugin catalog")),
    };
    let url = format!("https://api.github.com/repos/{repo}/git/trees/main?recursive=1");
    let client =
        remote::client().map_err(|_| AccordError::invalid("Cannot initialize plugin downloads"))?;
    let data = remote::get(client.get(url), 6 * 1024 * 1024)
        .await
        .map_err(|e| AccordError::invalid(e.to_string()))?;
    let tree: Value = serde_json::from_slice(&data)
        .map_err(|_| AccordError::invalid("Invalid GitHub response"))?;
    entries(repo, &tree)
}

// Show only Markdown components supported by the importer. Never follow manifest URLs.
fn entries(repo: &str, tree: &Value) -> Result<Value> {
    let invalid = || AccordError::invalid("Invalid or truncated GitHub tree");
    let sha = tree["sha"]
        .as_str()
        .filter(|s| remote::commit_id(s))
        .ok_or_else(invalid)?;
    if tree["truncated"] != false {
        return Err(invalid());
    }
    let mut groups = BTreeMap::<(&str, String), Vec<&str>>::new();
    for file in tree["tree"].as_array().ok_or_else(invalid)? {
        if file["type"] != "blob" || file["mode"] != "100644" {
            continue;
        }
        let Some(path) = file["path"].as_str() else {
            continue;
        };
        let parts: Vec<_> = path.split('/').collect();
        let (name, folder, component) = match parts.as_slice() {
            ["skills", ".curated", name, "SKILL.md"] if repo == "openai/skills" => {
                (*name, 3, *name)
            }
            [
                "plugins" | "external_plugins",
                name,
                "skills",
                skill,
                "SKILL.md",
            ] => (*name, 2, *skill),
            [
                "plugins" | "external_plugins",
                name,
                "commands" | "agents",
                file,
            ] if file.ends_with(".md") => (*name, 2, file.trim_end_matches(".md")),
            _ => continue,
        };
        if !valid_component(name) || name.len() > 128 || !valid_component(component) {
            continue;
        }
        groups
            .entry((name, parts[..folder].join("/")))
            .or_default()
            .push(component);
    }
    let items=groups.into_iter().map(|((name,path),parts)|json!({
        "name":name,"description":parts.join(" · "), "source":format!("github:{repo}@{sha}#{path}")
    })).collect::<Vec<_>>();
    Ok(json!({"items":items}))
}

fn children(root: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .take(512)
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
}

fn local(home: &Path) -> Value {
    let mut items = vec![];
    for (base, origin) in [
        (".codex", "Codex"),
        (".claude", "Claude Code"),
        (".agents", "Agents"),
    ] {
        if let Some(dir) = plugin_subdir(home, &format!("{base}/skills")) {
            for path in children(&dir) {
                let Ok(Some(text)) = read_text(&path.join("SKILL.md"), 128 * 1024) else {
                    continue;
                };
                if let Some((name, description, _)) = crate::skills::metadata(&text)
                    && valid_component(&name)
                {
                    items.push(json!({"name":name,"description":description,"origin":origin,"source":path}));
                }
            }
        }
        if let Some(cache) = plugin_subdir(home, &format!("{base}/plugins/cache")) {
            for plugin in children(&cache).flat_map(|dir| children(&dir)).take(256) {
                let Some(name) = plugin
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| valid_component(s))
                else {
                    continue;
                };
                for path in children(&plugin).take(16) {
                    let Ok(files) = import_files(&Source::package(path.clone())) else {
                        continue;
                    };
                    if !files.is_empty() {
                        let labels = files
                            .keys()
                            .take(8)
                            .filter_map(|p| p.iter().nth(1)?.to_str())
                            .collect::<Vec<_>>();
                        items.push(json!({"name":name,"description":labels.join(" · "),"origin":origin,"source":path}));
                    }
                }
            }
        }
    }
    items.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    json!({"items":items})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_filters_unusable_components_and_pins_source() {
        let sha = "a".repeat(40);
        let mut tree = json!({"sha":sha, "truncated":false, "tree":[
            {"type":"blob","mode":"100644","path":"plugins/demo/skills/foo/SKILL.md"},
            {"type":"blob","mode":"120000","path":"plugins/link/commands/demo.md"},
            {"type":"blob","mode":"100644","path":"plugins/other/hooks/run.sh"}
        ]});
        let data = entries("openai/plugins", &tree).unwrap();
        assert_eq!(data["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            data["items"][0]["source"],
            format!("github:openai/plugins@{sha}#plugins/demo")
        );
        tree["truncated"] = json!(true);
        assert!(entries("openai/plugins", &tree).is_err());
    }

    #[tokio::test]
    #[ignore = "live GitHub"]
    async fn live_marketplace() {
        let home = tempfile::tempdir().unwrap();
        for (src, id) in [
            ("skills", "aspnet-core"),
            ("claude", "code-review"),
            ("codex", "adobe"),
        ] {
            let value = desktop_catalog(home.path().to_owned(), src).await.unwrap();
            let list = value["items"].as_array().unwrap();
            eprintln!("{src} {}", list.len());
            let item = list.iter().find(|i| i["name"] == id).unwrap_or(&list[0]);
            let name = item["name"].as_str().unwrap();
            desktop_plugin_action(
                home.path(),
                home.path(),
                "install",
                Some(name),
                item["source"].as_str(),
            )
            .await
            .unwrap();
            assert!(
                home.path()
                    .join(".accordcode/plugins")
                    .join(name)
                    .join(DISABLED)
                    .is_dir()
            );
        }
    }
}
