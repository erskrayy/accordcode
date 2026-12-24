use std::{
    collections::{HashMap, HashSet},
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use accordcode_domain::{
    AccordError, ApiProtocol, Auth, ClientProfile, ConnectionId, ConnectionProfile,
    ConnectionStore, ErrorKind, Result, SecretRef, SecretStore, SecretValue,
};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::secrets::validate_key;

const FORMAT_VERSION: u16 = 1;
// Linux and the other supported Unix targets use this value for O_NOFOLLOW.
const O_NOFOLLOW: i32 = 0o400000;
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
        Auth::ApiKey(reference) => Ok(reference),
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
    if profile.model_ids.is_empty()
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
    for profile in &document.connections {
        for name in profile.headers.keys() {
            let name = name.to_ascii_lowercase();
            let sensitive = name.contains("auth")
                || name.contains("key")
                || name.contains("token")
                || name.contains("secret")
                || name.contains("cookie");
            if sensitive {
                return Err(AccordError::invalid(
                    "Sensitive connection headers cannot be included in a metadata backup; remove them before backup",
                ));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u16,
    connections: Vec<ConnectionProfile>,
    pending_cleanup: Vec<SecretRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected_connection: Option<ConnectionId>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            connections: Vec::new(),
            pending_cleanup: Vec::new(),
            selected_connection: None,
        }
    }
}

impl Document {
    fn validate(&self) -> Result<()> {
        if self.version != FORMAT_VERSION {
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
        }
        if self
            .selected_connection
            .as_ref()
            .is_some_and(|id| !identifiers.contains(id))
        {
            return Err(storage_error("Selected connection does not exist"));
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

pub struct ConnectionLease<S: SecretStore> {
    inner: Arc<Inner<S>>,
    profile: ConnectionProfile,
    secret: SecretValue,
    lease_lock: File,
    connection_lock: File,
}

impl<S: SecretStore> ConnectionLease<S> {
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

fn read_private_backup(path: &Path) -> Result<Vec<u8>> {
    reject_symlink_components(path, false)?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)
        .map_err(|_| storage_error("Cannot open connection backup without following symlinks"))?;
    let opened_metadata = file
        .metadata()
        .map_err(|_| storage_error("Cannot inspect opened connection backup"))?;
    if !opened_metadata.is_file() || opened_metadata.permissions().mode() & 0o077 != 0 {
        return Err(storage_error(
            "Connection backup must be a regular private file (mode 0600)",
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|_| storage_error("Cannot read connection backup"))?;
    // Revalidate the path and compare the opened inode with the path. This
    // closes the check/read race for a replaced final component and catches a
    // parent directory replaced by a symlink during the read.
    reject_symlink_components(path, false)?;
    let path_metadata = fs::symlink_metadata(path)
        .map_err(|_| storage_error("Cannot revalidate connection backup"))?;
    if path_metadata.file_type().is_symlink() || !same_file(&opened_metadata, &path_metadata) {
        return Err(storage_error("Connection backup changed while being read"));
    }
    Ok(bytes)
}

fn write_private_backup(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    reject_symlink_components(parent, false)?;
    let parent_directory = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(parent)
        .map_err(|_| storage_error("Cannot open backup destination directory"))?;
    let opened_parent = parent_directory
        .metadata()
        .map_err(|_| storage_error("Cannot inspect backup destination directory"))?;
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
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(&temporary)
        .map_err(|_| storage_error("Cannot create private backup temporary file"))?;
    if file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .is_err()
    {
        let _ = fs::remove_file(&temporary);
        return Err(storage_error(
            "Cannot write private backup; destination unchanged",
        ));
    }
    let temporary_metadata = file
        .metadata()
        .map_err(|_| storage_error("Cannot inspect private backup temporary file"))?;
    if fs::hard_link(&temporary, path).is_err() {
        let _ = fs::remove_file(&temporary);
        return Err(storage_error(
            "Cannot create backup; destination unchanged or already exists",
        ));
    }
    let destination = fs::symlink_metadata(path)
        .map_err(|_| storage_error("Backup written; destination could not be revalidated"))?;
    if !destination.is_file()
        || destination.file_type().is_symlink()
        || destination.permissions().mode() & 0o077 != 0
        || !same_file(&temporary_metadata, &destination)
    {
        let _ = fs::remove_file(&temporary);
        return Err(storage_error(
            "Backup destination changed during write; inspect backup file",
        ));
    }
    reject_symlink_components(parent, false)?;
    let current_parent = fs::symlink_metadata(parent)
        .map_err(|_| storage_error("Backup written; destination directory changed"))?;
    if !same_file(&opened_parent, &current_parent) {
        let _ = fs::remove_file(&temporary);
        return Err(storage_error(
            "Backup destination directory changed during write; inspect backup file",
        ));
    }
    fs::remove_file(&temporary)
        .map_err(|_| storage_error("Backup written; temporary file cleanup failed"))?;
    parent_directory.sync_all().map_err(|_| {
        storage_error("Backup written, but directory durability could not be confirmed")
    })
}

impl<S: SecretStore> FileConnectionStore<S> {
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
        private_file(&lock_path)?;
        let _lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(lock_path)
            .map_err(|_| storage_error("Cannot open connections lock"))?;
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
        private_file(&lock_path)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(lock_path)
            .map_err(|_| storage_error("Cannot open connections lock"))?;
        lock.lock()
            .map_err(|_| storage_error("Cannot lock connections directory"))?;
        Ok(lock)
    }

    fn open_lease_lock(&self) -> Result<File> {
        let path = self.inner.directory.join(LEASE_LOCK_FILE);
        private_file(&path)?;
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|_| storage_error("Cannot open connection lease lock"))
    }

    fn acquire_lease_shared(&self) -> Result<File> {
        let lock = self.open_lease_lock()?;
        lock.lock_shared()
            .map_err(|_| storage_error("Cannot acquire connection lease lock"))?;
        Ok(lock)
    }

    fn open_connection_lease_lock(&self, connection_id: &ConnectionId) -> Result<File> {
        let path = self.inner.directory.join(format!(
            ".connections-lease-{}.lock",
            connection_id.as_str()
        ));
        private_file(&path)?;
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .map_err(|_| storage_error("Cannot open connection lease lock"))
    }

    fn acquire_connection_lease_shared(&self, connection_id: &ConnectionId) -> Result<File> {
        let lock = self.open_connection_lease_lock(connection_id)?;
        lock.lock_shared()
            .map_err(|_| storage_error("Cannot acquire connection lease lock"))?;
        Ok(lock)
    }

    fn ensure_no_active_connection_lease(&self, connection_id: &ConnectionId) -> Result<()> {
        let lock = self.open_connection_lease_lock(connection_id)?;
        match lock.try_lock() {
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
        let lock = self.open_lease_lock()?;
        match lock.try_lock() {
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

    fn persist(&self, state: &mut State, next: Document) -> Result<()> {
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
        validate_backup_headers(&state.document)?;
        let bytes = serde_json::to_vec_pretty(&state.document)
            .map_err(|_| storage_error("Cannot serialize connection metadata backup"))?;
        write_private_backup(destination.as_ref(), &bytes)
    }

    /// Restore metadata into an empty store. Secret values are deliberately
    /// left to the existing rekey flow.
    pub fn restore(&self, source: impl AsRef<Path>) -> Result<()> {
        let source = source.as_ref();
        let bytes = read_private_backup(source)?;
        let document: Document = serde_json::from_slice(&bytes)
            .map_err(|_| storage_error("Invalid connection backup JSON; target unchanged"))?;
        document.validate()?;
        validate_backup_headers(&document)?;
        if !document.pending_cleanup.is_empty() {
            return Err(storage_error(
                "Backup contains a pending cleanup journal; target unchanged",
            ));
        }
        let (mut state, _lock) = self.locked_state()?;
        if !state.document.connections.is_empty() || !state.document.pending_cleanup.is_empty() {
            return Err(storage_error(
                "Restore requires an empty connections store with no pending cleanup",
            ));
        }
        self.ensure_no_active_leases()?;
        if !state.active.is_empty() {
            return Err(storage_error(
                "Restore requires an empty connections store with no active leases",
            ));
        }
        self.persist(&mut state, document)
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
        let secret = self
            .inner
            .secrets
            .read(secret_ref(&profile)?)
            .map_err(|_| storage_error("Secure secret store is unavailable"))?
            .ok_or_else(|| storage_error("Connection key is missing; supply a new key"))?;
        validate_key(&secret)?;
        let lease_lock = self.acquire_lease_shared()?;
        let connection_lock = self.acquire_connection_lease_shared(connection_id)?;
        *state.active.entry(connection_id.clone()).or_default() += 1;
        Ok(ConnectionLease {
            inner: self.inner.clone(),
            profile,
            secret,
            lease_lock,
            connection_lock,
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
        let (mut state, _lock) = self.locked_state()?;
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
            let removed = next.connections.remove(index);
            next.pending_cleanup.push(secret_ref(&removed)?.clone());
            if next.selected_connection.as_ref() == Some(connection_id) {
                next.selected_connection = None;
            }
            self.persist(&mut state, next)?;
        }
        self.clean_pending(&mut state)
            .map_err(|_| storage_error("Connection deleted; secure-store cleanup remains pending; retry_cleanup is required"))
    }
}
