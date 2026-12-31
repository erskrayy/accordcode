//! Download public, explicitly requested packages. No credentials, lifecycle scripts or git checkout.
use std::{
    fs,
    io::{self, Error, Read},
    path::Path,
    time::Duration,
};

use aws_lc_rs::digest;
use base64::prelude::{BASE64_STANDARD, Engine as _};
use reqwest::Client;
use serde_json::Value;

const MIB: usize = 1024 * 1024;
const MAX_ARCHIVE: usize = 64 * MIB;

#[derive(Debug, PartialEq)]
enum Registry<'a> {
    Github(&'a str, &'a str),
    Npm(&'a str, &'a str),
}

pub(super) struct Remote<'a> {
    registry: Registry<'a>,
    subdir: &'a str,
}

fn segment(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.len() <= 255
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(super) fn parse(input: &str) -> io::Result<Option<Remote<'_>>> {
    let (source, subdir) = input.split_once('#').unwrap_or((input, ""));
    let registry = if let Some(repo) = source
        .strip_prefix("github:")
        .or_else(|| source.strip_prefix("https://github.com/"))
    {
        let (repo, revision) = repo.split_once('@').unwrap_or((repo, "HEAD"));
        let repo = repo.trim_end_matches('/');
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        if !repo
            .split_once('/')
            .is_some_and(|(a, b)| segment(a) && segment(b))
            || !revision.split('/').all(segment)
        {
            return Err(Error::other("Use github:owner/repo[@ref][#folder]"));
        }
        Registry::Github(repo, revision)
    } else if let Some(package) = source.strip_prefix("npm:") {
        let (name, version) = package
            .rsplit_once('@')
            .filter(|(s, _)| !s.is_empty())
            .unwrap_or((package, "latest"));
        let scoped = name
            .strip_prefix('@')
            .and_then(|s| s.split_once('/'))
            .is_some_and(|(scope, id)| segment(scope) && segment(id));
        if !(segment(name) || scoped) || !segment(version) {
            return Err(Error::other(
                "Use npm:package[@version] or npm:@scope/package[@version]",
            ));
        }
        Registry::Npm(name, version)
    } else if source.contains("://") {
        return Err(Error::other(
            "Only public GitHub repository URLs are supported",
        ));
    } else {
        return Ok(None);
    };
    if input.len() > 1024 || (input.contains('#') && !subdir.split('/').all(segment)) {
        return Err(Error::other("Invalid package path"));
    }
    Ok(Some(Remote { registry, subdir }))
}

// Translate marketplace metadata into the same restricted source syntax as chat input.
pub(super) fn catalog_source(source: &Value) -> Option<String> {
    let kind = source["source"].as_str()?;
    let spec = if kind == "npm" {
        let package = source["package"].as_str()?;
        let version = source
            .get("version")
            .map_or(Some("latest"), Value::as_str)?;
        if source.get("registry").is_some() || !segment(version) {
            return None;
        }
        format!("npm:{package}@{version}")
    } else {
        let repo = match kind {
            "github" => source["repo"].as_str()?,
            "url" | "git-subdir" => source["url"]
                .as_str()?
                .strip_prefix("https://github.com/")?,
            _ => return None,
        };
        if repo.contains(['@', '#']) {
            return None;
        }
        let revision = match source.get("sha") {
            Some(sha) => sha.as_str().filter(|s| commit_id(s))?,
            None => source.get("ref").map_or(Some("HEAD"), Value::as_str)?,
        };
        if !revision.split('/').all(segment) {
            return None;
        }
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        let mut spec = format!("github:{repo}@{revision}");
        if kind == "git-subdir" || source.get("path").is_some() {
            let path = source["path"].as_str()?;
            spec.push('#');
            spec.push_str(path.strip_prefix("./").unwrap_or(path));
        }
        spec
    };
    parse(&spec).ok()??;
    Some(spec)
}

pub(super) fn client() -> io::Result<Client> {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .user_agent(concat!("AccordCode/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| Error::other("Cannot initialize plugin downloads"))
}
impl Remote<'_> {
    pub(super) async fn download(self) -> io::Result<(tempfile::TempDir, String)> {
        let client = client()?;
        let (bytes, mut pinned) = match self.registry {
            Registry::Github(repo, revision) => {
                let sha = if commit_id(revision) {
                    revision.to_owned()
                } else {
                    let url = format!("https://api.github.com/repos/{repo}/commits/{revision}");
                    let response = get(
                        client
                            .get(url)
                            .header("Accept", "application/vnd.github.sha"),
                        128,
                    )
                    .await?;
                    let sha = std::str::from_utf8(&response).unwrap_or_default().trim();
                    if !commit_id(sha) {
                        return Err(Error::other("Invalid GitHub commit ID"));
                    }
                    sha.to_owned()
                };
                let url = format!("https://codeload.github.com/{repo}/tar.gz/{sha}");
                (
                    get(client.get(url), MAX_ARCHIVE).await?,
                    format!("github:{repo}@{sha}"),
                )
            }
            Registry::Npm(package, version) => {
                let id = package.replace('/', "%2F");
                let url = format!("https://registry.npmjs.org/{id}/{version}");
                let metadata: Value = serde_json::from_slice(&get(client.get(url), MIB).await?)?;
                let version = metadata["version"]
                    .as_str()
                    .filter(|v| segment(v) && metadata["name"] == package)
                    .ok_or_else(|| Error::other("Unexpected npm package metadata"))?;
                let integrity = metadata["dist"]["integrity"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("sha512-"))
                    .ok_or_else(|| Error::other("npm package is missing SHA-512 integrity data"))?;
                // Never follow a tarball URL supplied by a package.
                let short = package.rsplit('/').next().unwrap();
                let url = format!("https://registry.npmjs.org/{package}/-/{short}-{version}.tgz");
                let bytes = get(client.get(url), MAX_ARCHIVE).await?;
                verify_npm(&bytes, integrity)?;
                (bytes, format!("npm:{package}@{version}"))
            }
        };
        let subdir = self.subdir.to_owned();
        if !subdir.is_empty() {
            pinned.push('#');
            pinned.push_str(&subdir);
        }
        tokio::task::spawn_blocking(move || {
            let tmp = tempfile::tempdir()?;
            unpack(&bytes, tmp.path(), Path::new(&subdir))?;
            Ok((tmp, pinned))
        })
        .await
        .map_err(|_| Error::other("Plugin import interrupted"))?
    }
}

pub(super) fn commit_id(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn verify_npm(bytes: &[u8], integrity: &str) -> io::Result<()> {
    if BASE64_STANDARD.encode(digest::digest(&digest::SHA512, bytes)) != integrity {
        return Err(Error::other("npm archive integrity check failed"));
    }
    Ok(())
}

pub(super) async fn get(request: reqwest::RequestBuilder, limit: usize) -> io::Result<Vec<u8>> {
    let mut response = request
        .send()
        .await
        .map_err(|_| Error::other("Cannot reach plugin registry"))?;
    if !response.status().is_success() {
        return Err(Error::other(format!(
            "Plugin registry returned {}",
            response.status()
        )));
    }
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::other("Incomplete plugin download"))?
    {
        if data.len() + chunk.len() > limit {
            return Err(Error::other(format!(
                "Plugin download exceeds {limit} bytes"
            )));
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

// Both registries wrap the tree in one directory. Recreate only regular input
// files used by the local importer, never links, permissions or archive metadata.
fn unpack(bytes: &[u8], dest: &Path, subdir: &Path) -> io::Result<()> {
    let decoder = flate2::read::GzDecoder::new(bytes).take((128 * MIB + 1) as u64);
    let mut archive = tar::Archive::new(decoder);
    let mut prefix = None;
    let mut matched = false;
    let mut total = 0;
    for (index, item) in archive.entries()?.enumerate() {
        let mut item = item?;
        if index >= 16384 {
            return Err(Error::other("Too many plugin archive entries"));
        }
        if !item.header().entry_type().is_file() {
            continue;
        }
        let raw = item.path_bytes();
        let path = std::str::from_utf8(&raw).map_err(|_| Error::other("Invalid archive path"))?;
        let (wrapper, relative) = path
            .split_once('/')
            .ok_or_else(|| Error::other("Missing package root"))?;
        if path.len() > 1024
            || path.contains('\\')
            || path.chars().any(char::is_control)
            || path.split('/').any(|p| matches!(p, "." | ".." | ""))
            || prefix.get_or_insert_with(|| wrapper.to_owned()) != wrapper
        {
            return Err(Error::other("Unsafe plugin archive path"));
        }
        let Ok(file) = Path::new(relative).strip_prefix(subdir) else {
            continue;
        };
        matched = true;
        let limit = match file.file_name().and_then(|f| f.to_str()) {
            Some("marketplace.json") => MIB,
            Some("plugin.json") => 65536,
            Some("SKILL.md") => 128 * 1024,
            Some(f) if f.ends_with(".md") => 32 * 1024,
            _ => continue,
        };
        if item.size() > limit as u64 {
            if file.extension().is_some_and(|ext| ext == "json") {
                return Err(Error::other("Plugin manifest too large"));
            }
            continue;
        }
        total += item.size();
        if total > (32 * MIB) as u64 {
            return Err(Error::other("Plugin inputs exceed 32 MiB"));
        }
        let out = dest.join(file);
        fs::create_dir_all(out.parent().unwrap())?;
        let mut target = fs::File::create_new(out)?;
        if io::copy(&mut item, &mut target)? != item.size() {
            return Err(Error::other("Incomplete plugin file"));
        }
    }
    // tar stops at the end marker. Finish gzip to check its trailer and bound padding.
    let mut decoder = archive.into_inner();
    io::copy(&mut decoder, &mut io::sink())?;
    if decoder.limit() == 0 {
        return Err(Error::other("Expanded plugin archive exceeds 128 MiB"));
    }
    if !matched {
        return Err(Error::other("No files at the requested package path"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use tar::{Builder, EntryType, Header};

    #[test]
    fn catalog_sources_preserve_pins_and_reject_arbitrary_hosts_and_commands() {
        use serde_json::json;
        let sha = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            catalog_source(&json!({
                "source":"git-subdir", "url":"https://github.com/team/tool.git",
                "path":"./packages/kit", "ref":"main", "sha":sha
            })),
            Some(format!("github:team/tool@{sha}#packages/kit"))
        );
        assert_eq!(
            catalog_source(&json!({"source":"npm","package":"@team/kit","version":"1.0.0"}))
                .as_deref(),
            Some("npm:@team/kit@1.0.0")
        );
        for value in [
            json!({"source":"url", "url":"https://other.invalid/demo"}),
            json!({"source":"command", "command":"ignored"}),
            json!({"source":"github","repo":"team/tool","sha":"bad"}),
            json!({"source":"github","repo":"team/tool","path":"../other"}),
            json!({"source":"npm","package":"demo","registry":"https://other.invalid"}),
        ] {
            assert!(catalog_source(&value).is_none());
        }
    }

    #[test]
    fn only_explicit_public_sources_are_remote() {
        assert!(parse("../local market").unwrap().is_none());
        let src = parse("https://github.com/team/tools.git@release/v1#packs/a")
            .unwrap()
            .unwrap();
        assert_eq!(src.registry, Registry::Github("team/tools", "release/v1"));
        assert_eq!(src.subdir, "packs/a");
        for (spec, name, version) in [
            ("npm:@team/pkg", "@team/pkg", "latest"),
            ("npm:@team/pkg@1.2.3", "@team/pkg", "1.2.3"),
            ("npm:my-pkg@beta", "my-pkg", "beta"),
        ] {
            assert_eq!(
                parse(spec).unwrap().unwrap().registry,
                Registry::Npm(name, version)
            );
        }
        for spec in [
            "https://github.com.other/owner/name",
            "https://user@github.com/org/pkg",
            "github:../pkg",
            "github:team/repo@bad?query",
            "github:team/repo#../file",
            "github:team/repo#./",
            "npm:pkg@../file",
            "npm:@team/%2f",
            "npm:@team",
            "npm:foo#foo\\bar",
            "npm:pkg@",
            "npm:evil/outside",
        ] {
            assert!(parse(spec).is_err(), "{spec}");
        }
    }

    fn archive(entries: &[(&str, EntryType, &str)]) -> Vec<u8> {
        let mut tar = Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (path, kind, body) in entries {
            let mut header = Header::new_gnu();
            header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
            header.set_entry_type(*kind);
            header.set_size(body.len() as u64);
            header.set_cksum();
            tar.append(&header, body.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[tokio::test]
    async fn selected_folder_keeps_markdown_and_manifest_but_no_links_or_scripts() {
        let tmp = tempfile::tempdir().unwrap();
        let data = archive(&[
            (
                "package/demo/.codex-plugin/plugin.json",
                EntryType::Regular,
                r#"{"commands":"./extras"}"#,
            ),
            (
                "package/demo/extras/check.md",
                EntryType::Regular,
                "Check $ARGUMENTS",
            ),
            ("package/demo/extras/link.md", EntryType::Symlink, ""),
            ("package/demo/extras/linked.md", EntryType::Link, ""),
            ("package/demo/hooks.js", EntryType::Regular, "ignored"),
            (
                "package/demo/dist/skills/read/SKILL.md",
                EntryType::Regular,
                "---\nname: read\ndescription: read\n---\nbody",
            ),
            (
                "package/other/commands/wrong.md",
                EntryType::Regular,
                "other",
            ),
        ]);
        let stage = tmp.path().join("stage");
        unpack(&data, &stage, Path::new("demo")).unwrap();
        assert_eq!(fs::read_dir(stage.join("extras")).unwrap().count(), 1);
        assert!(!stage.join("hooks.js").exists());
        assert!(!stage.join("other").exists());
        let home = tmp.path().join("home");
        fs::create_dir(&home).unwrap();
        super::super::from_folder(&home, "kit", stage, "", true)
            .await
            .unwrap();
        assert_eq!(
            crate::commands::custom_command_names(&home, &home),
            ["/kit:check"]
        );
        assert_eq!(crate::skills::discover(&home, &home)[0].name, "kit:read");
    }

    #[test]
    fn bad_paths_corruption_and_duplicate_files_abort_staging() {
        let tmp = tempfile::tempdir().unwrap();
        for path in ["package/../outside.md", "/tmp/file.md", "package/a\\b.md"] {
            let data = archive(&[(path, EntryType::Regular, "data")]);
            assert!(unpack(&data, &tmp.path().join("stage"), Path::new("")).is_err());
        }
        assert!(!tmp.path().join("outside.md").exists());
        let one = ("package/commands/one.md", EntryType::Regular, "text");
        for entries in [
            [one, one],
            [one, ("other/file.md", EntryType::Regular, "other")],
        ] {
            let dir = tempfile::tempdir().unwrap();
            assert!(unpack(&archive(&entries), dir.path(), Path::new("")).is_err());
        }
        let data = archive(&[one]);
        let integrity = BASE64_STANDARD.encode(digest::digest(&digest::SHA512, &data));
        verify_npm(&data, &integrity).unwrap();
        let broken = &data[..data.len() - 3];
        assert!(verify_npm(broken, &integrity).is_err());
        assert!(unpack(broken, tmp.path(), Path::new("")).is_err());
    }
}
