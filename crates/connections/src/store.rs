use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use accordcode_domain::{
    AccordError, ApiProtocol, Auth, ClientProfile, ConnectionId, ConnectionProfile,
    ConnectionStore, ErrorKind, ModelCache, ModelMetadata, Result, SecretRef, SecretStore,
    SecretValue,
};
use nix::libc::{O_NOFOLLOW, O_NONBLOCK};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::secrets::validate_key;

const FORMAT_VERSION: u16 = 1;
const OVERRIDES_VERSION: u16 = 2;
const CATALOG_VERSION: u16 = 3;
type Catalog = BTreeMap<String, ModelMetadata>;
const LEASE_LOCK_FILE: &str = ".connections-leases.lock";

pub(crate) fn storage_error(message: &'static str) -> AccordError {
    AccordError {
        kind: ErrorKind::Storage,
        message: message.to_owned(),
    }
}

fn random_id() -> Result<String> {
    let mut bytes = [0_u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|_| storage_error("Cannot obtain an OS-generated identifier"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn secret_ref(profile: &ConnectionProfile) -> Result<&SecretRef> {
    match &profile.auth {
        Auth::ApiKey(reference) if !reference.as_str().starts_with("siwc-") => Ok(reference),
        Auth::ChatGptPlan(reference) if reference.as_str().starts_with("siwc-") => Ok(reference),
        _ => Err(AccordError {
            kind: ErrorKind::Unsupported,
            message: "Unsupported connection authentication".to_owned(),
        }),
    }
}

pub fn validate_profile(profile: &ConnectionProfile) -> Result<()> {
    if profile.name.trim().is_empty() || profile.name.chars().any(char::is_control) {
        return Err(AccordError::invalid(
            "Connection name must not be blank or contain controls",
        ));
    }
    let plan = matches!(profile.auth, Auth::ChatGptPlan(_));
    if plan
        && (profile.base_url != "https://api.openai.com/v1"
            || profile.protocol != ApiProtocol::OpenAiResponses
            || profile.client_profile != ClientProfile::Default
            || !profile.headers.is_empty())
    {
        return Err(AccordError::invalid(
            "ChatGPT plan connections use only the official Responses endpoint without custom headers",
        ));
    }
    if (!plan && profile.model_ids.is_empty())
        || profile.model_ids.iter().any(|model| {
            model.trim().is_empty() || model.trim() != model || model.chars().any(char::is_control)
        })
    {
        return Err(AccordError::invalid("Enter at least one nonblank model ID"));
    }
    let invalid_url = || {
        AccordError::invalid(
            "Use an absolute HTTPS URL or loopback HTTP URL without credentials, query or fragment",
        )
    };
    if profile
        .base_url
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
        || profile.base_url.contains('\\')
        || !profile.base_url.contains("://")
    {
        return Err(invalid_url());
    }
    let url = Url::parse(&profile.base_url).map_err(|_| invalid_url())?;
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
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid_url());
    }
    for (name, value) in &profile.headers {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            || value.len() > 4096
            || value
                .chars()
                .any(|ch| ch.is_control() || ch == '\r' || ch == '\n')
        {
            return Err(AccordError::invalid(
                "Header names and values must be valid single-line HTTP headers",
            ));
        }
    }
    if let Some(cache) = &profile.model_cache {
        for model in &cache.models {
            if model.id.trim().is_empty() || model.id.chars().any(char::is_control) {
                return Err(AccordError::invalid("Cached model IDs must not be blank"));
            }
        }
    }
    secret_ref(profile)?;
    Ok(())
}

fn validate_backup_headers(document: &Document) -> Result<()> {
    if document
        .connections
        .iter()
        .any(ConnectionProfile::has_custom_headers)
    {
        return Err(AccordError::invalid(
            "Connections with custom headers cannot be included in a metadata backup; remove them before backup",
        ));
    }
    Ok(())
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u16,
    connections: Vec<ConnectionProfile>,
    #[serde(default)]
    pending_cleanup: Vec<SecretRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected_connection: Option<ConnectionId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    model_overrides: BTreeMap<ConnectionId, Catalog>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    catalogs: BTreeMap<ConnectionId, Catalog>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            connections: Vec::new(),
            pending_cleanup: Vec::new(),
            selected_connection: None,
            model_overrides: BTreeMap::new(),
            catalogs: BTreeMap::new(),
        }
    }
}

impl Document {
    fn required_version(&self) -> u16 {
        if !self.catalogs.is_empty() {
            CATALOG_VERSION
        } else if self.model_overrides.is_empty() {
            FORMAT_VERSION
        } else {
            OVERRIDES_VERSION
        }
    }

    fn require_connection(&self, id: &ConnectionId) -> Result<()> {
        if self.connections.iter().any(|p| p.id == *id) {
            Ok(())
        } else {
            Err(AccordError {
                kind: ErrorKind::NotFound,
                message: "Connection not found".into(),
            })
        }
    }

    fn validate(&self) -> Result<()> {
        if self.version != self.required_version() {
            return Err(storage_error("Unsupported connections format version"));
        }
        let mut identifiers = HashSet::new();
        let mut references = HashSet::new();
        for profile in &self.connections {
            validate_profile(profile)
                .map_err(|_| storage_error("Invalid connection metadata; file left unchanged"))?;
            if !identifiers.insert(&profile.id) || !references.insert(secret_ref(profile)?) {
                return Err(storage_error("Duplicate connection ID or secret reference"));
            }
            if let Some(catalog) = self.catalogs.get(&profile.id) {
                let cache = profile
                    .model_cache
                    .as_ref()
                    .ok_or_else(|| storage_error("Missing model cache"))?;
                let ids: HashSet<_> = cache.models.iter().map(|m| &m.id).collect();
                if ids.len() != cache.models.len()
                    || ids.len() != catalog.len()
                    || catalog.keys().any(|id| !ids.contains(id))
                    || cache.models.iter().any(|m| {
                        [m.price_in, m.price_out]
                            .into_iter()
                            .flatten()
                            .any(|p| !p.is_finite() || p < 0.0)
                    })
                {
                    return Err(storage_error("Invalid model catalog snapshot"));
                }
            }
        }
        if self
            .selected_connection
            .as_ref()
            .is_some_and(|id| !identifiers.contains(id))
        {
            return Err(storage_error("Selected connection does not exist"));
        }
        for (id, models) in self.model_overrides.iter().chain(&self.catalogs) {
            if !identifiers.contains(id) || models.is_empty() {
                return Err(storage_error("Invalid model metadata owner"));
            }
            for (model, settings) in models {
                if model.is_empty()
                    || model.trim() != model
                    || model.chars().any(char::is_control)
                    || settings.validate().is_err()
                {
                    return Err(storage_error("Invalid model metadata"));
                }
            }
        }
        for reference in &self.pending_cleanup {
            if !references.insert(reference) {
                return Err(storage_error(
                    "Invalid secret cleanup journal; file left unchanged",
                ));
            }
        }
        Ok(())
    }
}

/// Immutable snapshot of a validated backup and its intended destination.
pub struct ImportPreview {
    directory: PathBuf,
    before: Document,
    after: Document,
    additions: Vec<ConnectionId>,
    conflicts: Vec<ConnectionId>,
}

impl ImportPreview {
    pub fn incoming_overrides(
        &self,
        id: &ConnectionId,
    ) -> Option<&BTreeMap<String, ModelMetadata>> {
        if self.before.model_overrides.contains_key(id) {
            return None;
        }
        self.after.model_overrides.get(id)
    }
    pub fn additions(&self) -> &[ConnectionId] {
        &self.additions
    }
    pub fn conflicts(&self) -> &[ConnectionId] {
        &self.conflicts
    }
    pub fn incoming(&self) -> &[ConnectionProfile] {
        &self.after.connections[self.before.connections.len()..]
    }
}

/// Provider data captured with the credentials before starting discovery.
pub struct CatalogSnapshot {
    profile: ConnectionProfile,
    catalog: Option<Catalog>,
}

struct State {
    document: Document,
    active: HashMap<ConnectionId, usize>,
}

struct Inner<S> {
    directory: PathBuf,
    secrets: S,
    state: Mutex<State>,
}

pub struct FileConnectionStore<S: SecretStore> {
    inner: Arc<Inner<S>>,
}

#[derive(Debug)]
pub struct SaveOutcome {
    pub profile: ConnectionProfile,
    pub cleanup_pending: bool,
}

#[derive(Debug)]
pub struct DeleteOutcome {
    pub cleanup_pending: bool,
    pub active_connection: Option<ConnectionId>,
}

pub struct ConnectionLease<S: SecretStore> {
    inner: Arc<Inner<S>>,
    overrides: BTreeMap<String, ModelMetadata>,
    profile: ConnectionProfile,
    secret: SecretValue,
    lease_lock: File,
    connection_lock: File,
}

impl<S: SecretStore> ConnectionLease<S> {
    /// Snapshot taken under the same lock as the profile and secret.
    pub fn model_override(&self, model: &str) -> Option<&ModelMetadata> {
        self.overrides.get(model)
    }

    pub fn profile(&self) -> &ConnectionProfile {
        &self.profile
    }

    pub fn secret(&self) -> &SecretValue {
        &self.secret
    }
}

impl<S: SecretStore> std::fmt::Debug for ConnectionLease<S> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ConnectionLease")
            .field("connection_id", &self.profile.id)
            .field("secret", &self.secret)
            .finish()
    }
}

impl<S: SecretStore> Drop for ConnectionLease<S> {
    fn drop(&mut self) {
        // Each lease owns a separate open file description. Explicitly unlock
        // it so an inherited descriptor cannot keep the shared lease locked.
        let _ = self.lease_lock.unlock();
        let _ = self.connection_lock.unlock();
        if let Ok(mut state) = self.inner.state.lock()
            && let Some(count) = state.active.get_mut(&self.profile.id)
        {
            *count -= 1;
            if *count == 0 {
                state.active.remove(&self.profile.id);
            }
        }
    }
}

fn private_file(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.permissions().mode() & 0o077 == 0 => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(storage_error(
            "Storage files must be regular private files (mode 0600)",
        )),
    }
}

fn reject_symlink_components(path: &Path, allow_missing_leaf: bool) -> Result<()> {
    let components: Vec<_> = path.components().collect();
    let mut current = if path.is_absolute() {
        PathBuf::from("/")
    } else {
        PathBuf::new()
    };
    for (index, component) in components.iter().enumerate() {
        match component {
            Component::Prefix(prefix) => current.push(prefix.as_os_str()),
            Component::RootDir => current.push("/"),
            Component::CurDir => {}
            Component::ParentDir => current.push(".."),
            Component::Normal(part) => {
                current.push(part);
                match fs::symlink_metadata(&current) {
                    Ok(metadata) => {
                        if metadata.file_type().is_symlink() {
                            return Err(storage_error("Backup paths must not contain symlinks"));
                        }
                        if index + 1 < components.len() && !metadata.is_dir() {
                            return Err(storage_error(
                                "Backup path contains a non-directory component",
                            ));
                        }
                    }
                    Err(error)
                        if allow_missing_leaf
                            && index + 1 == components.len()
                            && error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => {
                        return Err(storage_error("Cannot inspect backup path components"));
                    }
                }
            }
        }
    }
    Ok(())
}

fn same_file(opened: &fs::Metadata, at_path: &fs::Metadata) -> bool {
    opened.dev() == at_path.dev() && opened.ino() == at_path.ino()
}

struct RemoveFileOnDrop<'a>(&'a Path);

impl Drop for RemoveFileOnDrop<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

fn validate_opened_path(file: &File, path: &Path, directory: bool) -> Result<fs::Metadata> {
    let opened = file
        .metadata()
        .map_err(|_| storage_error("Cannot inspect opened storage path"))?;
    let valid_type = if directory {
        opened.is_dir()
    } else {
        opened.is_file()
    };
    let valid_permissions = directory || opened.permissions().mode() & 0o077 == 0;
    if !valid_type || !valid_permissions {
        return Err(storage_error(if directory {
            "Storage path must be a directory"
        } else {
            "Storage files must be regular private files (mode 0600)"
        }));
    }
    let at_path = fs::symlink_metadata(path)
        .map_err(|_| storage_error("Cannot revalidate opened storage path"))?;
    let valid_path_type = if directory {
        at_path.is_dir()
    } else {
        at_path.is_file()
    };
    if at_path.file_type().is_symlink() || !valid_path_type || !same_file(&opened, &at_path) {
        return Err(storage_error("Storage path changed while being opened"));
    }
    Ok(opened)
}

fn open_nofollow(
    path: &Path,
    options: &mut OpenOptions,
    directory: bool,
) -> Result<(File, fs::Metadata)> {
    // O_NONBLOCK is required for FIFOs: open(2) must return before fstat can
    // reject a non-regular source or parent directory.
    options.custom_flags(O_NOFOLLOW | O_NONBLOCK);
    let file = options
        .open(path)
        .map_err(|_| storage_error("Cannot open storage path without following symlinks"))?;
    let metadata = validate_opened_path(&file, path, directory)?;
    Ok((file, metadata))
}

fn open_private_lock(path: &Path) -> Result<File> {
    open_private_lock_with(path, || {})
}

fn open_private_lock_with<F: FnOnce()>(path: &Path, before_open: F) -> Result<File> {
    let before = match fs::symlink_metadata(path) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(storage_error("Cannot inspect connection lock file")),
    };
    before_open();
    let mut options = OpenOptions::new();
    options
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600);
    let (file, metadata) = open_nofollow(path, &mut options, false)?;
    if before
        .is_some_and(|before| before.file_type().is_symlink() || !same_file(&before, &metadata))
    {
        return Err(storage_error(
            "Connection lock file changed while being opened",
        ));
    }
    Ok(file)
}

fn revalidate_lock(path: &Path, lock: &File) -> Result<()> {
    validate_opened_path(lock, path, false).map(|_| ())
}

fn read_private_backup(path: &Path) -> Result<Vec<u8>> {
    read_private_backup_with(path, || {})
}

fn read_private_backup_with<F: FnOnce()>(path: &Path, after_open: F) -> Result<Vec<u8>> {
    reject_symlink_components(path, false)?;
    let mut options = OpenOptions::new();
    options.read(true);
    let (mut file, _) = open_nofollow(path, &mut options, false)?;
    after_open();
    let mut bytes = Vec::new();
    const MAX_BACKUP: u64 = 32 * 1024 * 1024;
    (&mut file)
        .take(MAX_BACKUP + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| storage_error("Cannot read connection backup"))?;
    if bytes.len() as u64 > MAX_BACKUP {
        return Err(storage_error("Connection backup exceeds 32 MiB"));
    }
    // Revalidate every component after reading. The final inode check alone
    // follows an intermediate symlink and can otherwise accept a replaced parent.
    reject_symlink_components(path, false)?;
    validate_opened_path(&file, path, false)?;
    Ok(bytes)
}

fn finalize_backup(temporary: &Path, parent_directory: &File, result: Result<()>) -> Result<()> {
    let cleanup = fs::remove_file(temporary);
    let durability = parent_directory.sync_all();
    match (result, cleanup, durability) {
        (Ok(()), Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(_), Ok(())) => Err(storage_error(
            "Backup written; temporary file cleanup failed",
        )),
        (Ok(()), Ok(()), Err(_)) => Err(storage_error(
            "Backup written, but directory durability could not be confirmed",
        )),
        (Ok(()), Err(_), Err(_)) => Err(storage_error(
            "Backup written; temporary file cleanup failed and directory durability could not be confirmed",
        )),
        (Err(error), Ok(()), Ok(())) => Err(error),
        (Err(_), Err(_), Ok(())) => Err(storage_error(
            "Backup written; destination validation failed and temporary file cleanup failed",
        )),
        (Err(_), Ok(()), Err(_)) => Err(storage_error(
            "Backup written; destination validation failed and directory durability could not be confirmed",
        )),
        (Err(_), Err(_), Err(_)) => Err(storage_error(
            "Backup written; destination validation failed, temporary file cleanup failed, and directory durability could not be confirmed",
        )),
    }
}

fn write_private_backup(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    reject_symlink_components(parent, false)?;
    let mut options = OpenOptions::new();
    options.read(true);
    let (parent_directory, opened_parent) = open_nofollow(parent, &mut options, true)?;
    let path_parent = fs::symlink_metadata(parent)
        .map_err(|_| storage_error("Cannot inspect backup destination directory"))?;
    if !path_parent.is_dir()
        || path_parent.file_type().is_symlink()
        || !same_file(&opened_parent, &path_parent)
    {
        return Err(storage_error(
            "Backup destination directory must not be a symlink",
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(_) => {
            return Err(storage_error(
                "Backup destination already exists; refusing to overwrite it",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(storage_error("Cannot inspect backup destination")),
    }
    let temporary = parent.join(format!(".accordcode-backup-{}.tmp", random_id()?));
    let _temporary_guard = RemoveFileOnDrop(&temporary);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let (mut file, temporary_metadata) = open_nofollow(&temporary, &mut options, false)?;
    if file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .is_err()
    {
        return Err(storage_error(
            "Cannot write private backup; destination unchanged",
        ));
    }
    if fs::hard_link(&temporary, path).is_err() {
        return Err(storage_error(
            "Cannot create backup; destination unchanged or already exists",
        ));
    }
    let result = (|| -> Result<()> {
        let destination = fs::symlink_metadata(path)
            .map_err(|_| storage_error("Backup written; destination could not be revalidated"))?;
        if !destination.is_file()
            || destination.file_type().is_symlink()
            || destination.permissions().mode() & 0o077 != 0
            || !same_file(&temporary_metadata, &destination)
        {
            return Err(storage_error(
                "Backup destination changed during write; inspect backup file",
            ));
        }
        reject_symlink_components(parent, false)?;
        let current_parent = fs::symlink_metadata(parent)
            .map_err(|_| storage_error("Backup written; destination directory changed"))?;
        if !same_file(&opened_parent, &current_parent) {
            return Err(storage_error(
                "Backup destination directory changed during write; inspect backup file",
            ));
        }
        Ok(())
    })();
    finalize_backup(&temporary, &parent_directory, result)
}

impl<S: SecretStore> FileConnectionStore<S> {
    pub fn shared(&self) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::clone(&self.inner),
        })
    }
    pub fn open(directory: impl AsRef<Path>, secrets: S) -> Result<Self> {
        let directory = directory.as_ref();
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
            .map_err(|_| storage_error("Cannot create private connections directory"))?;
        let metadata = fs::symlink_metadata(directory)
            .map_err(|_| storage_error("Cannot inspect connections directory"))?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(storage_error(
                "Use a private connections directory (mode 0700), without symlinks",
            ));
        }
        let directory = fs::canonicalize(directory)
            .map_err(|_| storage_error("Cannot resolve connections directory"))?;
        let lock_path = directory.join(".connections.lock");
        let _lock = open_private_lock(&lock_path)?;
        let path = directory.join("connections.json");
        private_file(&path)?;
        let document: Document = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| storage_error("Invalid connections JSON; file left unchanged"))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Document::default(),
            Err(_) => return Err(storage_error("Cannot read connection metadata")),
        };
        document.validate()?;
        Ok(Self {
            inner: Arc::new(Inner {
                directory,
                secrets,
                state: Mutex::new(State {
                    document,
                    active: HashMap::new(),
                }),
            }),
        })
    }

    fn state(&self) -> Result<MutexGuard<'_, State>> {
        self.inner
            .state
            .lock()
            .map_err(|_| storage_error("Connections state lock failed"))
    }

    fn acquire_file_lock(&self) -> Result<File> {
        let lock_path = self.inner.directory.join(".connections.lock");
        let lock = open_private_lock(&lock_path)?;
        lock.lock()
            .map_err(|_| storage_error("Cannot lock connections directory"))?;
        revalidate_lock(&lock_path, &lock)?;
        Ok(lock)
    }

    fn acquire_lease_shared(&self) -> Result<File> {
        let path = self.inner.directory.join(LEASE_LOCK_FILE);
        let lock = open_private_lock(&path)?;
        lock.lock_shared()
            .map_err(|_| storage_error("Cannot acquire connection lease lock"))?;
        revalidate_lock(&path, &lock)?;
        Ok(lock)
    }

    fn acquire_connection_lease_shared(&self, connection_id: &ConnectionId) -> Result<File> {
        let path = self.inner.directory.join(format!(
            ".connections-lease-{}.lock",
            connection_id.as_str()
        ));
        let lock = open_private_lock(&path)?;
        lock.lock_shared()
            .map_err(|_| storage_error("Cannot acquire connection lease lock"))?;
        revalidate_lock(&path, &lock)?;
        Ok(lock)
    }

    fn ensure_no_active_connection_lease(&self, connection_id: &ConnectionId) -> Result<()> {
        let path = self.inner.directory.join(format!(
            ".connections-lease-{}.lock",
            connection_id.as_str()
        ));
        let lock = open_private_lock(&path)?;
        let result = lock.try_lock();
        revalidate_lock(&path, &lock)?;
        match result {
            Ok(()) => Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => Err(AccordError::invalid(
                "Connection is active; release all task leases before deleting it",
            )),
            Err(std::fs::TryLockError::Error(_)) => {
                Err(storage_error("Cannot inspect active connection leases"))
            }
        }
    }

    fn ensure_no_active_leases(&self) -> Result<()> {
        let path = self.inner.directory.join(LEASE_LOCK_FILE);
        let lock = open_private_lock(&path)?;
        let result = lock.try_lock();
        revalidate_lock(&path, &lock)?;
        match result {
            Ok(()) => Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => Err(AccordError::invalid(
                "Connection is active; release all task leases before deleting or restoring it",
            )),
            Err(std::fs::TryLockError::Error(_)) => {
                Err(storage_error("Cannot inspect active connection leases"))
            }
        }
    }

    fn read_document(&self) -> Result<Document> {
        let path = self.inner.directory.join("connections.json");
        private_file(&path)?;
        let document: Document = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| storage_error("Invalid connections JSON; file left unchanged"))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Document::default(),
            Err(_) => return Err(storage_error("Cannot read connection metadata")),
        };
        document.validate()?;
        Ok(document)
    }

    /// Serialize one operation across processes with a short-lived file lock and
    /// refresh the cached metadata from disk first. The lock is never held for
    /// the lifetime of the store, so multiple AccordCode sessions can share one
    /// storage directory (and one working directory) at the same time.
    fn locked_state(&self) -> Result<(MutexGuard<'_, State>, File)> {
        let mut state = self.state()?;
        let lock = self.acquire_file_lock()?;
        state.document = self.read_document()?;
        Ok((state, lock))
    }

    fn persist(&self, state: &mut State, mut next: Document) -> Result<()> {
        next.version = next.required_version();
        next.validate()?;
        let bytes = serde_json::to_vec_pretty(&next)
            .map_err(|_| storage_error("Cannot serialize connection metadata"))?;
        let temporary = self
            .inner
            .directory
            .join(format!(".connections-{}.tmp", random_id()?));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|_| storage_error("Cannot create atomic metadata file; metadata unchanged"))?;
        let result = file
            .write_all(&bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temporary, self.inner.directory.join("connections.json")));
        if result.is_err() {
            let _ = fs::remove_file(temporary);
            return Err(storage_error(
                "Atomic metadata write failed; metadata unchanged",
            ));
        }
        state.document = next;
        File::open(&self.inner.directory).and_then(|directory| directory.sync_all())
            .map_err(|_| storage_error("Metadata replaced, but directory durability could not be confirmed; inspect saved state"))
    }

    fn clean_pending(&self, state: &mut State) -> Result<()> {
        while let Some(reference) = state.document.pending_cleanup.first().cloned() {
            self.inner.secrets.delete(&reference).map_err(|_| {
                storage_error(
                    "Secure store unavailable or deletion failed; secret cleanup remains pending",
                )
            })?;
            let mut next = state.document.clone();
            next.pending_cleanup.remove(0);
            self.persist(state, next)?;
        }
        Ok(())
    }

    pub fn retry_cleanup(&self) -> Result<()> {
        let (mut state, _lock) = self.locked_state()?;
        self.clean_pending(&mut state)
    }

    pub fn cleanup_pending(&self) -> Result<bool> {
        let (state, _lock) = self.locked_state()?;
        Ok(!state.document.pending_cleanup.is_empty())
    }

    /// Write a metadata-only backup without exporting any secret values.
    pub fn backup(&self, destination: impl AsRef<Path>) -> Result<()> {
        let (state, _lock) = self.locked_state()?;
        if !state.document.pending_cleanup.is_empty() {
            return Err(storage_error(
                "Secret cleanup is pending; run retry_cleanup before backup",
            ));
        }
        let mut clean = state.document.clone();
        let private_ids: HashSet<_> = clean
            .connections
            .iter()
            .filter(|p| matches!(p.auth, Auth::ChatGptPlan(_)))
            .map(|p| p.id.clone())
            .collect();
        clean.connections.retain(|p| !private_ids.contains(&p.id));
        clean.catalogs.retain(|id, _| !private_ids.contains(id));
        clean
            .model_overrides
            .retain(|id, _| !private_ids.contains(id));
        if clean
            .selected_connection
            .as_ref()
            .is_some_and(|id| private_ids.contains(id))
        {
            clean.selected_connection = None;
        }
        clean.version = clean.required_version();
        validate_backup_headers(&clean)?;
        let bytes = serde_json::to_vec_pretty(&clean)
            .map_err(|_| storage_error("Cannot serialize connection metadata backup"))?;
        if bytes.len() > 32 * 1024 * 1024 {
            return Err(storage_error("Connection backup exceeds 32 MiB"));
        }
        write_private_backup(destination.as_ref(), &bytes)
    }

    /// Restore metadata into an empty store. Secret values are deliberately
    /// left to the existing rekey flow.
    pub fn restore(&self, source: impl AsRef<Path>) -> Result<()> {
        let plan = self.preview_import(source)?;
        if !plan.before.connections.is_empty() {
            return Err(storage_error(
                "Restore requires an empty connections store with no pending cleanup",
            ));
        }
        self.import_missing(plan)
    }

    pub fn preview_import(&self, source: impl AsRef<Path>) -> Result<ImportPreview> {
        let source = source.as_ref();
        let bytes = read_private_backup(source)?;
        let mut document: Document = serde_json::from_slice(&bytes)
            .map_err(|_| storage_error("Invalid connection backup JSON; target unchanged"))?;
        document.validate()?;
        validate_backup_headers(&document)?;
        if document
            .connections
            .iter()
            .any(|p| matches!(p.auth, Auth::ChatGptPlan(_)))
        {
            return Err(AccordError::invalid(
                "ChatGPT registrations must be authorized on this host",
            ));
        }
        if !document.pending_cleanup.is_empty() {
            return Err(storage_error(
                "Backup contains a pending cleanup journal; target unchanged",
            ));
        }
        let (state, _lock) = self.locked_state()?;
        if !state.document.pending_cleanup.is_empty() {
            return Err(storage_error("Complete pending cleanup before importing"));
        }
        let mut after = state.document.clone();
        if after.connections.is_empty() {
            after.selected_connection = document.selected_connection;
        }
        let existing: HashSet<_> = state.document.connections.iter().map(|p| &p.id).collect();
        let mut additions = Vec::new();
        let mut conflicts = Vec::new();
        for mut profile in document.connections {
            if existing.contains(&profile.id) {
                conflicts.push(profile.id);
                continue;
            }
            // A backup must never choose which key to read or delete on this host.
            profile.auth = Auth::ApiKey(SecretRef::try_from(random_id()?)?);
            if let Some(settings) = document.model_overrides.remove(&profile.id) {
                after.model_overrides.insert(profile.id.clone(), settings);
            }
            if let Some(catalog) = document.catalogs.remove(&profile.id) {
                after.catalogs.insert(profile.id.clone(), catalog);
            }
            additions.push(profile.id.clone());
            after.connections.push(profile);
        }
        after.version = after.required_version();
        after.validate()?;
        Ok(ImportPreview {
            directory: self.inner.directory.clone(),
            before: state.document.clone(),
            after,
            additions,
            conflicts,
        })
    }

    pub fn import_missing(&self, plan: ImportPreview) -> Result<()> {
        let (mut state, _lock) = self.locked_state()?;
        if plan.directory != self.inner.directory || plan.before != state.document {
            return Err(storage_error("Import destination changed; preview again"));
        }
        self.ensure_no_active_leases()?;
        if !state.active.is_empty() {
            return Err(storage_error(
                "Restore requires an empty connections store with no active leases",
            ));
        }
        if plan.additions.is_empty() {
            return Ok(());
        }
        self.persist(&mut state, plan.after)
    }

    /// For network refreshes use `commit_discovery` to check extended fields too.
    pub fn save_catalog(
        &self,
        expected: &ConnectionProfile,
        cache: ModelCache,
        catalog: Catalog,
    ) -> Result<()> {
        self.write_catalog(expected, None, cache, catalog)
    }

    pub fn commit_discovery(
        &self,
        snapshot: CatalogSnapshot,
        cache: ModelCache,
        catalog: Catalog,
    ) -> Result<()> {
        self.write_catalog(&snapshot.profile, Some(&snapshot), cache, catalog)
    }

    fn write_catalog(
        &self,
        expected: &ConnectionProfile,
        prior: Option<&CatalogSnapshot>,
        cache: ModelCache,
        catalog: Catalog,
    ) -> Result<()> {
        let (mut state, _lock) = self.locked_state()?;
        if prior.is_some_and(|previous| {
            previous.catalog.as_ref() != state.document.catalogs.get(&expected.id)
        }) {
            return Err(storage_error(
                "Model catalog changed during discovery; refresh again",
            ));
        }
        let mut next = state.document.clone();
        let profile = next
            .connections
            .iter_mut()
            .find(|p| *p == expected)
            .ok_or_else(|| storage_error("Connection changed during discovery; refresh again"))?;
        if profile
            .model_cache
            .as_ref()
            .is_some_and(|old| old.fetched_at > cache.fetched_at)
        {
            return Err(storage_error(
                "Catalog snapshot is older than current cache",
            ));
        }
        if matches!(profile.auth, Auth::ChatGptPlan(_)) {
            profile.model_ids = cache.models.iter().map(|m| m.id.clone()).collect();
        }
        profile.model_cache = Some(cache);
        next.catalogs.insert(expected.id.clone(), catalog);
        self.persist(&mut state, next)
    }

    pub fn clear_catalog(&self, id: &ConnectionId) -> Result<()> {
        let (mut state, _lock) = self.locked_state()?;
        let mut next = state.document.clone();
        next.require_connection(id)?;
        next.catalogs.remove(id);
        for profile in &mut next.connections {
            if &profile.id == id {
                profile.model_cache = None;
            }
        }
        self.persist(&mut state, next)
    }

    /// Manual fields take precedence without modifying the provider snapshot.
    pub fn effective_catalog(&self, id: &ConnectionId) -> Result<Catalog> {
        let (state, _lock) = self.locked_state()?;
        state.document.require_connection(id)?;
        let mut catalog = state.document.catalogs.get(id).cloned().unwrap_or_default();
        if let Some(overrides) = state.document.model_overrides.get(id) {
            for (model, settings) in overrides {
                catalog
                    .entry(model.clone())
                    .or_default()
                    .apply_overrides(settings)?;
            }
        }
        Ok(catalog)
    }

    pub fn model_overrides(&self, id: &ConnectionId) -> Result<BTreeMap<String, ModelMetadata>> {
        let (state, _lock) = self.locked_state()?;
        state.document.require_connection(id)?;
        Ok(state
            .document
            .model_overrides
            .get(id)
            .cloned()
            .unwrap_or_default())
    }

    /// Replace one manual override. None restores provider defaults for the model.
    pub fn set_model_override(
        &self,
        id: &ConnectionId,
        model: &str,
        settings: Option<ModelMetadata>,
    ) -> Result<()> {
        let (mut state, _lock) = self.locked_state()?;
        state.document.require_connection(id)?;
        let mut next = state.document.clone();
        if let Some(value) = settings.filter(|v| v != &ModelMetadata::default()) {
            value.validate()?;
            next.model_overrides
                .entry(id.clone())
                .or_default()
                .insert(model.to_owned(), value);
        } else if let Some(models) = next.model_overrides.get_mut(id) {
            models.remove(model);
            if models.is_empty() {
                next.model_overrides.remove(id);
            }
        }
        self.persist(&mut state, next)
    }

    pub fn selected_connection(&self) -> Result<Option<ConnectionId>> {
        let (state, _lock) = self.locked_state()?;
        Ok(state.document.selected_connection.clone())
    }

    pub fn select_connection(&self, id: &ConnectionId) -> Result<()> {
        let (mut state, _lock) = self.locked_state()?;
        if !state
            .document
            .connections
            .iter()
            .any(|entry| &entry.id == id)
        {
            return Err(AccordError::invalid("Unknown connection ID"));
        }
        let mut next = state.document.clone();
        next.selected_connection = Some(id.clone());
        self.persist(&mut state, next)
    }

    /// Settings import may reorder an already configured model on the active
    /// API-key connection. This updates metadata only: no keyring access,
    /// cleanup, network request, new model, endpoint or authentication change.
    pub fn prefer_existing_active_model(
        &self,
        expected: &ConnectionProfile,
        model: &str,
    ) -> Result<()> {
        if !matches!(expected.auth, Auth::ApiKey(_)) {
            return Err(AccordError::invalid(
                "Only existing API connection defaults can be imported",
            ));
        }
        let (mut state, _lock) = self.locked_state()?;
        if state.document.selected_connection.as_ref() != Some(&expected.id) {
            return Err(storage_error(
                "Active connection changed; preview settings again",
            ));
        }
        let mut next = state.document.clone();
        let profile = next
            .connections
            .iter_mut()
            .find(|p| *p == expected)
            .ok_or_else(|| storage_error("Connection changed; preview settings again"))?;
        let index = profile
            .model_ids
            .iter()
            .position(|id| id == model)
            .ok_or_else(|| {
                AccordError::invalid("Model is not configured in the active connection")
            })?;
        if index != 0 {
            let model = profile.model_ids.remove(index);
            profile.model_ids.insert(0, model);
            self.persist(&mut state, next)?;
        }
        Ok(())
    }

    pub fn create(
        &self,
        name: String,
        base_url: String,
        protocol: ApiProtocol,
        model_ids: Vec<String>,
        key: &SecretValue,
    ) -> Result<SaveOutcome> {
        let profile = ConnectionProfile {
            id: ConnectionId::try_from(random_id()?)?,
            name,
            base_url,
            protocol,
            model_ids,
            client_profile: ClientProfile::Default,
            auth: Auth::ApiKey(SecretRef::try_from(random_id()?)?),
            headers: std::collections::BTreeMap::new(),
            model_cache: None,
        };
        self.save(&profile, Some(key))
    }

    pub fn save(
        &self,
        profile: &ConnectionProfile,
        key: Option<&SecretValue>,
    ) -> Result<SaveOutcome> {
        self.save_checked(profile, key, None)
    }

    /// Replace a credential only if the profile shown at sign-in is still current.
    pub fn rekey_if_current(
        &self,
        expected: &ConnectionProfile,
        key: &SecretValue,
    ) -> Result<SaveOutcome> {
        self.save_checked(expected, Some(key), Some(expected))
    }

    /// Apply an edit only while the reviewed connection has not changed. This
    /// prevents another client rotating credentials between read and update.
    pub fn edit_if_current(
        &self,
        expected: &ConnectionProfile,
        edited: &ConnectionProfile,
        key: Option<&SecretValue>,
    ) -> Result<SaveOutcome> {
        if expected.id != edited.id {
            return Err(AccordError::invalid("Cannot change connection identity"));
        }
        self.save_checked(edited, key, Some(expected))
    }

    /// Disconnect future leases before attempting vault cleanup. Existing leases
    /// retain their own copy, just as during rotation. No remote revocation.
    pub fn sign_out(&self, expected: &ConnectionProfile) -> Result<()> {
        if matches!(expected.auth, Auth::ChatGptPlan(_)) {
            return Err(AccordError::invalid(
                "Use Connections to revoke ChatGPT plan access",
            ));
        }
        let (mut state, _lock) = self.locked_state()?;
        let mut next = state.document.clone();
        let profile = next
            .connections
            .iter_mut()
            .find(|p| *p == expected)
            .ok_or_else(|| storage_error("Connection changed; review before signing out"))?;
        next.pending_cleanup.push(secret_ref(profile)?.clone());
        profile.auth = Auth::ApiKey(SecretRef::try_from(random_id()?)?);
        profile.model_cache = None;
        next.catalogs.remove(&expected.id);
        self.persist(&mut state, next)?;
        self.clean_pending(&mut state).map_err(|_|storage_error("Signed out locally; secure-store cleanup remains pending; retry_cleanup is required"))
    }

    fn save_checked(
        &self,
        profile: &ConnectionProfile,
        key: Option<&SecretValue>,
        expected: Option<&ConnectionProfile>,
    ) -> Result<SaveOutcome> {
        validate_profile(profile)?;
        if let Some(key) = key {
            validate_key(key)?;
        }
        let (mut state, _lock) = self.locked_state()?;
        let previous = state
            .document
            .connections
            .iter()
            .find(|entry| entry.id == profile.id)
            .cloned();
        if matches!(profile.auth, Auth::ChatGptPlan(_))
            || previous
                .as_ref()
                .is_some_and(|p| matches!(p.auth, Auth::ChatGptPlan(_)))
        {
            return Err(AccordError::invalid(
                "ChatGPT account credentials and connection metadata are managed by OAuth",
            ));
        }
        if expected.is_some() && previous.as_ref() != expected {
            return Err(storage_error(
                "Connection changed; review the current connection and retry",
            ));
        }
        let mut saved = profile.clone();
        if let Some(key) = key {
            let reference = SecretRef::try_from(random_id()?)?;
            let mut journal = state.document.clone();
            journal.pending_cleanup.push(reference.clone());
            self.persist(&mut state, journal)?;
            if self.inner.secrets.write(&reference, key).is_err() {
                let _ = self.clean_pending(&mut state);
                return Err(storage_error(
                    "Secure store unavailable or key write failed; connection unchanged; inspect cleanup_pending",
                ));
            }
            saved.auth = Auth::ApiKey(reference);
        } else if let Some(previous) = &previous {
            if saved.auth != previous.auth {
                return Err(AccordError::invalid(
                    "Changing a secret reference requires a new key",
                ));
            }
        } else {
            let reference = secret_ref(&saved)?;
            if state.document.pending_cleanup.contains(reference)
                || state
                    .document
                    .connections
                    .iter()
                    .any(|entry| secret_ref(entry).ok() == Some(reference))
            {
                return Err(AccordError::invalid(
                    "Secret references cannot be shared or pending deletion",
                ));
            }
            let existing_key = self
                .inner
                .secrets
                .read(reference)
                .map_err(|_| storage_error("Secure secret store is unavailable"))?
                .ok_or_else(|| storage_error("Connection key is missing; supply a new key"))?;
            validate_key(&existing_key)?;
        }
        let mut next = state.document.clone();
        if let Some(old) = &previous {
            if old.base_url != saved.base_url
                || old.protocol != saved.protocol
                || old.client_profile != saved.client_profile
                || old.headers != saved.headers
                || old.auth != saved.auth
            {
                saved.model_cache = None;
            }
            // A basic refresh can advance fetched_at without changing any models.
            if old.model_cache.as_ref().map(|cache| &cache.models)
                != saved.model_cache.as_ref().map(|cache| &cache.models)
            {
                next.catalogs.remove(&saved.id);
            }
        }
        next.connections.retain(|entry| entry.id != saved.id);
        next.connections.push(saved.clone());
        next.pending_cleanup
            .retain(|reference| Some(reference) != secret_ref(&saved).ok());
        if let Some(previous) = previous
            && previous.auth != saved.auth
        {
            next.pending_cleanup.push(secret_ref(&previous)?.clone());
        }
        self.persist(&mut state, next)?;
        let cleanup_pending = self.clean_pending(&mut state).is_err();
        Ok(SaveOutcome {
            profile: saved,
            cleanup_pending,
        })
    }

    pub fn acquire(&self, connection_id: &ConnectionId) -> Result<ConnectionLease<S>> {
        let (mut state, _lock) = self.locked_state()?;
        self.acquire_locked(&mut state, connection_id)
    }

    pub fn begin_discovery(
        &self,
        id: &ConnectionId,
    ) -> Result<(ConnectionLease<S>, CatalogSnapshot)> {
        let (mut state, _lock) = self.locked_state()?;
        let lease = self.acquire_locked(&mut state, id)?;
        let snapshot = CatalogSnapshot {
            profile: lease.profile.clone(),
            catalog: state.document.catalogs.get(id).cloned(),
        };
        Ok((lease, snapshot))
    }

    fn acquire_locked(
        &self,
        state: &mut State,
        connection_id: &ConnectionId,
    ) -> Result<ConnectionLease<S>> {
        let profile = state
            .document
            .connections
            .iter()
            .find(|profile| &profile.id == connection_id)
            .cloned()
            .ok_or_else(|| AccordError {
                kind: ErrorKind::NotFound,
                message: "Connection not found".to_owned(),
            })?;
        if matches!(profile.auth, Auth::ChatGptPlan(_)) {
            return Err(AccordError::invalid(
                "ChatGPT account requires an authorized plan lease",
            ));
        }
        let secret = self
            .inner
            .secrets
            .read(secret_ref(&profile)?)
            .map_err(|_| storage_error("Secure secret store is unavailable"))?
            .ok_or_else(|| storage_error("Connection key is missing; supply a new key"))?;
        validate_key(&secret)?;
        self.make_lease(state, profile, secret)
    }

    fn make_lease(
        &self,
        state: &mut State,
        profile: ConnectionProfile,
        secret: SecretValue,
    ) -> Result<ConnectionLease<S>> {
        let connection_id = &profile.id;
        let lease_lock = self.acquire_lease_shared()?;
        let connection_lock = self.acquire_connection_lease_shared(connection_id)?;
        *state.active.entry(connection_id.clone()).or_default() += 1;
        Ok(ConnectionLease {
            overrides: state
                .document
                .model_overrides
                .get(connection_id)
                .cloned()
                .unwrap_or_default(),
            inner: self.inner.clone(),
            profile,
            secret,
            lease_lock,
            connection_lock,
        })
    }
}

include!("plan_store.rs");

impl<S: SecretStore> FileConnectionStore<S> {
    /// Remove exactly the reviewed API profile under the same authoritative
    /// lock as ordinary deletion; report deferred keyring cleanup separately.
    /// Session histories are independent of this metadata operation.
    pub fn delete_if_current(&self, expected: &ConnectionProfile) -> Result<DeleteOutcome> {
        self.remove_connection(&expected.id, Some(expected))
    }

    fn remove_connection(
        &self,
        connection_id: &ConnectionId,
        expected: Option<&ConnectionProfile>,
    ) -> Result<DeleteOutcome> {
        let (mut state, _lock) = self.locked_state()?;
        if let Some(expected) = expected
            && (expected.id != *connection_id
                || state
                    .document
                    .connections
                    .iter()
                    .find(|p| &p.id == connection_id)
                    != Some(expected))
        {
            return Err(AccordError::invalid(
                "Connection changed or was removed; refresh and review again",
            ));
        }
        self.ensure_no_active_connection_lease(connection_id)?;
        if state.active.contains_key(connection_id) {
            return Err(AccordError::invalid(
                "Connection is active; release all task leases before deleting it",
            ));
        }
        let mut next = state.document.clone();
        if let Some(index) = next
            .connections
            .iter()
            .position(|profile| &profile.id == connection_id)
        {
            if matches!(next.connections[index].auth, Auth::ChatGptPlan(_)) {
                return Err(AccordError::invalid(
                    "Disconnect ChatGPT from Connections first; do not silently discard its registration",
                ));
            }
            let removed = next.connections.remove(index);
            next.model_overrides.remove(connection_id);
            next.catalogs.remove(connection_id);
            next.pending_cleanup.push(secret_ref(&removed)?.clone());
            if next.selected_connection.as_ref() == Some(connection_id) {
                next.selected_connection = None;
            }
            self.persist(&mut state, next)?;
        }
        let cleanup_pending = self.clean_pending(&mut state).is_err();
        Ok(DeleteOutcome {
            cleanup_pending,
            active_connection: state.document.selected_connection.clone(),
        })
    }
}

impl<S: SecretStore> ConnectionStore for FileConnectionStore<S> {
    fn list(&self) -> Result<Vec<ConnectionProfile>> {
        let (state, _lock) = self.locked_state()?;
        Ok(state.document.connections.clone())
    }

    fn get(&self, connection_id: &ConnectionId) -> Result<Option<ConnectionProfile>> {
        let (state, _lock) = self.locked_state()?;
        Ok(state
            .document
            .connections
            .iter()
            .find(|profile| &profile.id == connection_id)
            .cloned())
    }

    fn put(&self, profile: &ConnectionProfile) -> Result<()> {
        if self.save(profile, None)?.cleanup_pending {
            return Err(storage_error(
                "Connection saved; secret cleanup remains pending",
            ));
        }
        Ok(())
    }

    fn delete(&self, connection_id: &ConnectionId) -> Result<()> {
        let removed = self.remove_connection(connection_id, None)?;
        if removed.cleanup_pending {
            return Err(storage_error(
                "Connection deleted; secure-store cleanup remains pending; retry_cleanup is required",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        finalize_backup, open_private_lock_with, random_id, read_private_backup_with, storage_error,
    };
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn backup_finalizer_cleans_up_after_post_link_error() {
        let root = std::env::temp_dir().join(format!(
            "accordcode-backup-finalizer-{}",
            random_id().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        let temporary = root.join("temporary");
        fs::write(&temporary, b"backup").unwrap();
        let parent = fs::File::open(&root).unwrap();

        let result = finalize_backup(
            &temporary,
            &parent,
            Err(storage_error("destination changed")),
        );
        assert!(result.is_err());
        assert!(!temporary.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restore_rechecks_parent_symlinks_after_read() {
        let root = std::env::temp_dir().join(format!(
            "accordcode-backup-parent-race-{}",
            random_id().unwrap()
        ));
        let real = root.join("real");
        let saved = root.join("saved");
        fs::create_dir_all(&real).unwrap();
        let path = real.join("backup.json");
        fs::write(&path, b"{}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        let result = read_private_backup_with(&path, || {
            fs::rename(&real, &saved).unwrap();
            std::os::unix::fs::symlink(&saved, &real).unwrap();
        });
        assert!(result.is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn lock_open_detects_regular_file_replacement() {
        let root =
            std::env::temp_dir().join(format!("accordcode-lock-race-{}", random_id().unwrap()));
        fs::create_dir(&root).unwrap();
        let path = root.join("lease.lock");
        let old = root.join("old.lock");
        let replacement = root.join("replacement.lock");
        fs::write(&path, b"old").unwrap();
        fs::write(&replacement, b"new").unwrap();
        for file in [&path, &replacement] {
            fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let result = open_private_lock_with(&path, || {
            fs::rename(&path, &old).unwrap();
            fs::rename(&replacement, &path).unwrap();
        });
        assert!(result.is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
