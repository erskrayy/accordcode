//! Safe binary update check and atomic replacement.
//!
//! Manifests are JSON documents with per-target URL, SHA-256 and size.
//! Only HTTPS URLs or loopback HTTP URLs are accepted; local manifest paths
//! are allowed for offline testing. Settings and sessions are never touched.

use std::{
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use accordcode_domain::{AccordError, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::{Host, Url};

const MAX_BINARY_BYTES: usize = 128 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReleaseTarget {
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub release_epoch: u32,
    pub version: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub targets: std::collections::BTreeMap<String, ReleaseTarget>,
}

#[derive(Clone, Debug)]
pub struct UpdateOptions {
    pub manifest: Option<String>,
    pub action: Action,
    pub binary: Option<PathBuf>,
    pub target: String,
    pub json: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Check,
    Apply,
}

fn current_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

pub fn host_target() -> String {
    let arch = std::env::consts::ARCH;
    let os = std::env::consts::OS;
    match os {
        "linux" => format!("{arch}-unknown-linux-gnu"),
        "macos" => format!("{arch}-apple-darwin"),
        "windows" => format!("{arch}-pc-windows-msvc"),
        other => format!("{arch}-unknown-{other}"),
    }
}

/// Compare dotted numeric versions; prerelease suffixes sort before release.
pub fn version_is_newer(candidate: &str, current: &str) -> bool {
    fn parts(version: &str) -> (Vec<u64>, bool) {
        let version = version.trim().trim_start_matches('v');
        let (core, pre) = match version.split_once('-') {
            Some((core, _)) => (core, true),
            None => (version, false),
        };
        let numbers = core
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect();
        (numbers, pre)
    }
    let (left, left_pre) = parts(candidate);
    let (right, right_pre) = parts(current);
    for index in 0..left.len().max(right.len()) {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    !left_pre && right_pre
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes);
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn constant_time_hex_eq(left: &str, right: &str) -> bool {
    let left = left.to_ascii_lowercase();
    let right = right.to_ascii_lowercase();
    if left.len() != right.len() || left.len() != 64 {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.bytes().zip(right.bytes()) {
        diff |= a ^ b;
    }
    diff == 0 && left.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_url(raw: &str) -> Result<Url> {
    let invalid = || AccordError::invalid("Use HTTPS or loopback HTTP release URLs");
    let url = Url::parse(raw).map_err(|_| invalid())?;
    let loopback = match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    };
    if !url.has_host()
        || !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}

fn redirect_allowed(origin: &Url, next: &Url) -> bool {
    if !next.username().is_empty() || next.password().is_some() || next.fragment().is_some() {
        return false;
    }
    let same_origin = origin.scheme() == next.scheme()
        && origin.host() == next.host()
        && origin.port_or_known_default() == next.port_or_known_default();
    if same_origin {
        return true;
    }
    // GitHub Release URLs redirect to its signed asset storage. Never follow
    // an arbitrary cross-host hop or a TLS downgrade. No auth headers are sent.
    origin.scheme() == "https"
        && origin.host_str() == Some("github.com")
        && origin.port_or_known_default() == Some(443)
        && next.scheme() == "https"
        && next.port_or_known_default() == Some(443)
        && matches!(
            next.host_str(),
            Some(
                "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
                    | "github-releases.githubusercontent.com"
            )
        )
}
fn update_client(origin: Url, limit: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(limit)
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 || !redirect_allowed(&origin, attempt.url()) {
                attempt.error("Unsafe update redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|_| AccordError::invalid("Cannot create HTTP client"))
}
async fn bounded_response(
    mut response: reqwest::Response,
    limit: usize,
    label: &str,
) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(AccordError::invalid(format!(
            "{label} exceeds the size limit"
        )));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| AccordError::invalid(format!("Cannot read {label}")))?
    {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err(AccordError::invalid(format!(
                "{label} exceeds the size limit"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn load_manifest(source: &str) -> Result<Manifest> {
    let bytes = if source.starts_with("http://") || source.starts_with("https://") {
        let url = validate_url(source)?;
        let client = update_client(url.clone(), Duration::from_secs(20))?;
        let response = client.get(url).send().await.map_err(|error| {
            AccordError::invalid(format!("Cannot fetch update manifest: {error}"))
        })?;
        if !response.status().is_success() {
            return Err(AccordError::invalid(format!(
                "Update manifest returned HTTP {}",
                response.status().as_u16()
            )));
        }
        bounded_response(response, MAX_MANIFEST_BYTES as usize, "Update manifest").await?
    } else if let Some(path) = source.strip_prefix("file://") {
        let metadata =
            fs::metadata(path).map_err(|_| AccordError::invalid("Cannot read update manifest"))?;
        if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES {
            return Err(AccordError::invalid(
                "Update manifest is too large or not a file",
            ));
        }
        fs::read(path).map_err(|_| AccordError::invalid("Cannot read update manifest"))?
    } else {
        let metadata = fs::metadata(source)
            .map_err(|_| AccordError::invalid("Cannot read update manifest"))?;
        if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES {
            return Err(AccordError::invalid(
                "Update manifest is too large or not a file",
            ));
        }
        fs::read(source).map_err(|_| AccordError::invalid("Cannot read update manifest"))?
    };
    let manifest: Manifest = serde_json::from_slice(&bytes)
        .map_err(|_| AccordError::invalid("Invalid update manifest JSON"))?;
    if manifest.version.trim().is_empty() || manifest.version.len() > 64 {
        return Err(AccordError::invalid("Invalid version in update manifest"));
    }
    for target in manifest.targets.values() {
        validate_url(&target.url)?;
        if target.sha256.len() != 64 || !target.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(AccordError::invalid(
                "Manifest SHA-256 must be 64 hex characters",
            ));
        }
        if target
            .size
            .is_some_and(|size| size > MAX_BINARY_BYTES as u64)
        {
            return Err(AccordError::invalid(
                "Manifest binary size exceeds the limit",
            ));
        }
    }
    Ok(manifest)
}

async fn download(url: &str, expected_size: Option<u64>) -> Result<Vec<u8>> {
    let url = validate_url(url)?;
    let client = update_client(url.clone(), Duration::from_secs(60))?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|error| AccordError::invalid(format!("Cannot download update: {error}")))?;
    if !response.status().is_success() {
        return Err(AccordError::invalid(format!(
            "Update download returned HTTP {}",
            response.status().as_u16()
        )));
    }
    if let Some(length) = response.content_length() {
        if length > MAX_BINARY_BYTES as u64 {
            return Err(AccordError::invalid("Update binary exceeds the size limit"));
        }
        if expected_size.is_some_and(|size| size != length) {
            return Err(AccordError::invalid(
                "Update binary size does not match the manifest",
            ));
        }
    }
    let limit = expected_size.map_or(MAX_BINARY_BYTES, |size| {
        size.min(MAX_BINARY_BYTES as u64) as usize
    });
    let bytes = bounded_response(response, limit, "Update binary").await?;
    if expected_size.is_some_and(|size| size != bytes.len() as u64) {
        return Err(AccordError::invalid(
            "Update binary size does not match the manifest",
        ));
    }
    Ok(bytes)
}

fn temp_sibling(target: &Path) -> Result<PathBuf> {
    let parent = target
        .parent()
        .ok_or_else(|| AccordError::invalid("Update target has no parent directory"))?;
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("accordcode");
    Ok(parent.join(format!(
        ".{name}.update.{}.{}",
        std::process::id(),
        super::runner::random_hex()
    )))
}

/// A source-managed desktop generation must stay matched to the embedded Web UI
/// and GTK host. Updating only its engine would silently reintroduce version skew.
fn ensure_standalone_target(target: &Path) -> Result<()> {
    let resolved = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    if resolved == Path::new("/usr/lib/accordcode/accordcode") {
        return Err(AccordError::invalid(
            "This AccordCode installation is package-managed; update it using your package manager.",
        ));
    }
    if resolved.parent().is_some_and(|parent| {
        parent.join("revision").is_file()
            && parent.join("version").is_file()
            && parent
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "releases")
    }) {
        return Err(AccordError::invalid(
            "This is a matched AccordCode installation; run the curl installer again to update CLI and desktop together.",
        ));
    }
    Ok(())
}

/// Atomically replace `target` with verified bytes, retaining a backup for
/// rollback until the replacement is committed.
pub fn atomic_replace(target: &Path, bytes: &[u8], expected_sha256: &str) -> Result<()> {
    ensure_standalone_target(target)?;
    if !constant_time_hex_eq(&sha256_hex(bytes), expected_sha256) {
        return Err(AccordError::invalid(
            "Update binary SHA-256 does not match the manifest",
        ));
    }
    let parent = target
        .parent()
        .ok_or_else(|| AccordError::invalid("Update target has no parent directory"))?;
    if !parent.is_dir() {
        return Err(AccordError::invalid(
            "Update target directory does not exist",
        ));
    }
    match fs::symlink_metadata(target) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {}
        Ok(_) => {
            return Err(AccordError::invalid(
                "Refusing to replace a non-regular or symlinked update target",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(AccordError::invalid("Cannot inspect update target")),
    }
    let temporary = temp_sibling(target)?;
    let mut backup_os = temporary.as_os_str().to_os_string();
    backup_os.push(".backup");
    let backup = PathBuf::from(backup_os);
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o755))?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temporary);
        return Err(AccordError::invalid(format!(
            "Cannot write update binary: {error}"
        )));
    }
    let existed = fs::symlink_metadata(target).is_ok();
    if existed && fs::rename(target, &backup).is_err() {
        let _ = fs::remove_file(&temporary);
        return Err(AccordError::invalid("Cannot create update backup"));
    }
    if let Err(error) = fs::rename(&temporary, target) {
        let _ = fs::remove_file(&temporary);
        if existed {
            let _ = fs::rename(&backup, target);
        }
        return Err(AccordError::invalid(format!(
            "Cannot commit update; previous binary restored: {error}"
        )));
    }
    if existed {
        let _ = fs::remove_file(&backup);
    }
    Ok(())
}

fn parse_options(args: &[String]) -> Result<Option<UpdateOptions>> {
    let mut manifest = None;
    let mut action = None;
    let mut binary = None;
    let mut target = None;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        let (key, inline) = match arg.split_once('=') {
            Some((key, value)) => (key, Some(value.to_owned())),
            None => (arg, None),
        };
        let mut index_ref = index;
        let mut value = || -> Result<String> {
            if let Some(value) = inline.clone() {
                return Ok(value);
            }
            index_ref += 1;
            args.get(index_ref)
                .cloned()
                .ok_or_else(|| AccordError::invalid(format!("{key} requires a value")))
        };
        match key {
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(None);
            }
            "--manifest" => manifest = Some(value()?),
            "--check" => {
                if action.is_some() {
                    return Err(AccordError::invalid(
                        "Specify only one of --check or --apply",
                    ));
                }
                action = Some(Action::Check);
            }
            "--apply" | "--update" => {
                if action.is_some() {
                    return Err(AccordError::invalid(
                        "Specify only one of --check or --apply",
                    ));
                }
                action = Some(Action::Apply);
            }
            "--binary" => binary = Some(PathBuf::from(value()?)),
            "--target" => target = Some(value()?),
            "--json" => json = true,
            other => {
                return Err(AccordError::invalid(format!(
                    "Unknown update option: {other}. Use --help"
                )));
            }
        }
        index = index_ref + 1;
    }
    let manifest = manifest.or_else(|| std::env::var("ACCORDCODE_UPDATE_MANIFEST").ok());
    let manifest = manifest.ok_or_else(|| {
        AccordError::invalid("Pass --manifest URL|PATH or set ACCORDCODE_UPDATE_MANIFEST")
    })?;
    Ok(Some(UpdateOptions {
        manifest: Some(manifest),
        action: action.unwrap_or(Action::Check),
        binary,
        target: target.unwrap_or_else(host_target),
        json,
    }))
}

pub fn usage() -> &'static str {
    "Usage: accordcode update [--check|--apply] --manifest URL|PATH [options]
Checks for or atomically installs a new binary using a signed-by-hash manifest.
Options:
  --manifest URL|PATH   Manifest location (https, loopback http, local path)
  --check               Compare versions (default)
  --apply               Download, verify SHA-256 and atomically replace the binary
  --binary PATH         Target binary (default: current executable)
  --target TRIPLE       Target triple (default: host)
  --json                Machine-readable output
Settings and session storage are never modified. On failure the previous binary is restored."
}

pub async fn command(args: &[String]) -> Result<()> {
    let Some(options) = parse_options(args)? else {
        return Ok(());
    };
    let source = options.manifest.as_deref().unwrap_or_default();
    let manifest = load_manifest(source).await?;
    let current = current_version();
    let available = manifest.release_epoch == 1 && version_is_newer(&manifest.version, &current);
    let target = manifest.targets.get(&options.target);
    let binary = options.binary.unwrap_or(
        std::env::current_exe()
            .map_err(|_| AccordError::invalid("Cannot locate current executable"))?,
    );
    if options.action == Action::Check {
        if options.json {
            println!(
                "{}",
                json!({
                    "current_version": current,
                    "latest_version": manifest.version,
                    "update_available": available,
                    "target": options.target,
                    "download_url": target.map(|target| target.url.clone()),
                    "sha256": target.map(|target| target.sha256.clone()),
                    "notes": manifest.notes,
                })
            );
        } else {
            println!("Current version: {current}");
            println!("Latest version:  {}", manifest.version);
            println!("Update available: {}", if available { "yes" } else { "no" });
            if let Some(target) = target {
                println!("Download URL:    {}", target.url);
                println!("SHA-256:         {}", target.sha256);
            }
        }
        return Ok(());
    }
    if !available {
        if options.json {
            println!(
                "{}",
                json!({"current_version": current, "latest_version": manifest.version, "updated": false})
            );
        } else {
            println!("Already up to date ({current})");
        }
        return Ok(());
    }
    let target = target.ok_or_else(|| {
        AccordError::invalid(format!(
            "Manifest has no release for target {}",
            options.target
        ))
    })?;
    ensure_standalone_target(&binary)?;
    let bytes = download(&target.url, target.size).await?;
    atomic_replace(&binary, &bytes, &target.sha256)?;
    if options.json {
        println!(
            "{}",
            json!({
                "current_version": current,
                "latest_version": manifest.version,
                "updated": true,
                "binary": binary.to_string_lossy(),
                "sha256": sha256_hex(&bytes),
            })
        );
    } else {
        println!(
            "Updated {} from {current} to {}",
            binary.display(),
            manifest.version
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_ordering_handles_prerelease() {
        assert!(version_is_newer("0.2.0", "0.1.2"));
        assert!(version_is_newer("1.0.0", "0.9.9"));
        assert!(!version_is_newer("0.1.2", "0.1.2"));
        assert!(!version_is_newer("0.1.1", "0.1.2"));
        assert!(version_is_newer("0.2.0", "0.2.0-rc1"));
        assert!(!version_is_newer("0.2.0-rc1", "0.2.0"));
    }

    #[test]
    fn rejects_insecure_release_urls() {
        assert!(validate_url("https://example.com/a").is_ok());
        assert!(validate_url("http://127.0.0.1:8080/a").is_ok());
        assert!(validate_url("http://localhost/a").is_ok());
        assert!(validate_url("http://example.com/a").is_err());
        assert!(validate_url("file:///etc/passwd").is_err());
        assert!(validate_url("https://user:pass@example.com/a").is_err());
    }

    #[test]
    fn release_redirect_only_allows_origin_and_github_https_asset_hosts() {
        let start = Url::parse(
            "https://github.com/erskrayy/accordcode/releases/download/v0.0.1/manifest.json",
        )
        .unwrap();
        for url in [
            "https://github.com/x",
            "https://release-assets.githubusercontent.com/asset?signature=fixture",
            "https://objects.githubusercontent.com/asset",
        ] {
            assert!(redirect_allowed(&start, &Url::parse(url).unwrap()));
        }
        for url in [
            "http://github.com/x",
            "https://evil.invalid/x",
            "https://release-assets.githubusercontent.com.evil.invalid/x",
            "https://user:pass@release-assets.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com:8443/x",
            "http://127.0.0.1:8080/a",
        ] {
            assert!(
                !redirect_allowed(&start, &Url::parse(url).unwrap()),
                "{url}"
            );
        }
        let local = Url::parse("http://127.0.0.1:8080/manifest").unwrap();
        assert!(redirect_allowed(
            &local,
            &Url::parse("http://127.0.0.1:8080/next").unwrap()
        ));
        assert!(!redirect_allowed(
            &local,
            &Url::parse("http://127.0.0.1:8081/next").unwrap()
        ));
    }

    #[test]
    fn atomic_replace_verifies_hash_and_rolls_back_failure() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("accordcode");
        fs::write(&target, b"old-binary").unwrap();
        let new_bytes = b"new-binary";
        let hash = sha256_hex(new_bytes);
        assert!(atomic_replace(&target, new_bytes, &"0".repeat(64)).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old-binary");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        atomic_replace(&target, new_bytes, &hash).unwrap();
        assert_eq!(fs::read(&target).unwrap(), new_bytes);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    #[test]
    fn refuses_single_binary_update_for_matched_desktop() {
        let dir = tempfile::tempdir().unwrap();
        let generation = dir.path().join("releases").join("revision-fixture");
        fs::create_dir_all(&generation).unwrap();
        fs::write(generation.join("revision"), b"abc").unwrap();
        fs::write(generation.join("version"), b"0.1.3").unwrap();
        let target = generation.join("accordcode");
        fs::write(&target, b"old").unwrap();
        let link = dir.path().join("accordcode");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let bytes = b"new";
        let hash = sha256_hex(bytes);
        assert!(atomic_replace(&target, bytes, &hash).is_err());
        assert!(atomic_replace(&link, bytes, &hash).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
    }

    #[test]
    fn refuses_symlink_target() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::write(&real, b"old").unwrap();
        let link = dir.path().join("accordcode");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let bytes = b"new";
        let hash = sha256_hex(bytes);
        assert!(atomic_replace(&link, bytes, &hash).is_err());
        assert_eq!(fs::read(&real).unwrap(), b"old");
    }
}
