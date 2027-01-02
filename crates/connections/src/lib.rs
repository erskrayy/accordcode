mod secrets;
mod store;

pub use secrets::SecretToolStore;
pub use store::{
    CatalogSnapshot, ConnectionLease, DeleteOutcome, FileConnectionStore, ImportPreview,
    SaveOutcome, validate_profile,
};

/// Optional, independently versioned session archive owned by the session subsystem.
/// Connection backups never invoke this implicitly.
pub trait SessionBackup {
    type Preview;
    fn export(&self, destination: &std::path::Path) -> accordcode_domain::Result<()>;
    fn preview(&self, source: &std::path::Path) -> accordcode_domain::Result<Self::Preview>;
    fn import_missing(&self, preview: Self::Preview) -> accordcode_domain::Result<()>;
}
