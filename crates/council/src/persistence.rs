use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use accordcode_domain::{AccordError, ErrorKind, Result};
use serde::{Deserialize, Serialize};

use crate::Checkpoint;

const VERSION: u16 = 1;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Discussing,
    Stopped,
    Failed,
    Ready,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffStatus {
    None,
    Started,
    Confirmed,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRecord {
    pub id: String,
    pub checkpoint: Checkpoint,
    pub claude_session_id: Option<String>,
    pub summary: Option<String>,
    pub status: SessionStatus,
    pub handoff: HandoffStatus,
}

impl SessionRecord {
    pub fn handoff_id(&self) -> String {
        format!("{}-handoff", self.id)
    }

    fn validate(&self) -> Result<()> {
        validate_id(&self.id)?;
        if let Some(id) = &self.claude_session_id {
            validate_id(id)?;
        }
        let ready = self.status == SessionStatus::Ready;
        if ready != self.summary.is_some()
            || (!ready && self.handoff != HandoffStatus::None)
            || self
                .summary
                .as_ref()
                .is_some_and(|s| s.trim().is_empty() || s.len() > crate::state::MAX_ANSWER_BYTES)
        {
            return Err(storage("Invalid Council session state"));
        }
        self.checkpoint.validate()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<T> {
    version: u16,
    record: T,
}

#[derive(Clone)]
pub struct SessionStore {
    directory: PathBuf,
}

impl SessionStore {
    /// The caller holds the connection storage lock for the lifetime of this store.
    pub fn open(storage_directory: &Path) -> Result<Self> {
        require_private_directory(storage_directory)?;
        let directory = storage_directory.join("council-sessions");
        match DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => File::open(storage_directory)
                .and_then(|file| file.sync_all())
                .map_err(|_| storage("Cannot synchronize Council storage parent"))?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(storage("Cannot create Council session directory")),
        }
        require_private_directory(&directory)?;
        Ok(Self {
            directory: fs::canonicalize(directory)
                .map_err(|_| storage("Cannot resolve Council session directory"))?,
        })
    }

    pub fn save(&self, record: &SessionRecord) -> Result<()> {
        record.validate()?;
        let contents = serde_json::to_vec(&Envelope {
            version: VERSION,
            record,
        })
        .map_err(|_| storage("Cannot serialize Council session"))?;
        if contents.len() as u64 > MAX_BYTES {
            return Err(storage("Council session exceeds storage limit"));
        }
        let destination = self.directory.join(format!("{}.json", record.id));
        match fs::symlink_metadata(&destination) {
            Ok(metadata) => require_private_file(&metadata)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(storage("Cannot inspect previous Council session")),
        }
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = self
            .directory
            .join(format!(".session-{}-{sequence}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|_| storage("Cannot create temporary Council session"))?;
        let result = file
            .write_all(&contents)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temporary, &destination));
        if result.is_err() {
            let _ = fs::remove_file(temporary);
            return Err(storage("Cannot commit Council session"));
        }
        File::open(&self.directory)
            .and_then(|file| file.sync_all())
            .map_err(|_| {
                storage("Council session replaced but durability could not be confirmed")
            })?;
        Ok(())
    }

    pub fn load(&self, id: &str) -> Result<SessionRecord> {
        validate_id(id)?;
        let path = self.directory.join(format!("{id}.json"));
        let metadata =
            fs::symlink_metadata(&path).map_err(|_| storage("Cannot inspect Council session"))?;
        require_private_file(&metadata)?;
        let file = File::open(path).map_err(|_| storage("Cannot open Council session"))?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| storage("Cannot read Council session"))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(storage("Council session exceeds storage limit"));
        }
        let envelope: Envelope<serde_json::Value> = serde_json::from_slice(&bytes)
            .map_err(|_| storage("Invalid Council session document"))?;
        if envelope.version != VERSION {
            return Err(storage("Unsupported Council session format version"));
        }
        let record: SessionRecord = serde_json::from_value(envelope.record)
            .map_err(|_| storage("Invalid Council session record"))?;
        if record.id != id {
            return Err(storage("Council session ID mismatch"));
        }
        record.validate()?;
        Ok(record)
    }

    pub fn list_ids(&self) -> Result<Vec<String>> {
        let entries =
            fs::read_dir(&self.directory).map_err(|_| storage("Cannot list Council sessions"))?;
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|_| storage("Cannot inspect Council session entry"))?;
            let name = entry.file_name();
            if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json")) {
                validate_id(id)?;
                ids.push(id.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }
}

fn storage(message: &str) -> AccordError {
    AccordError {
        kind: ErrorKind::Storage,
        message: message.to_owned(),
    }
}

fn validate_id(id: &str) -> Result<()> {
    accordcode_domain::ConnectionId::try_from(id.to_owned()).map(|_| ())
}

fn require_private_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| storage("Cannot inspect Council session directory"))?;
    if !metadata.is_dir() || metadata.mode() & 0o077 != 0 {
        return Err(storage("Council session directory must be private"));
    }
    Ok(())
}

fn require_private_file(metadata: &fs::Metadata) -> Result<()> {
    if !metadata.is_file() || metadata.mode() & 0o077 != 0 || metadata.nlink() != 1 {
        return Err(storage("Council session file must be private"));
    }
    Ok(())
}
