use accordcode_domain::{AccordError, ErrorKind, Result};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const MANIFEST: &str = include_str!("../../../plugin/.claude-plugin/plugin.json");
const HOOKS: &str = include_str!("../../../plugin/hooks/hooks.json");
const SCRIPT: &str = include_str!("../../../plugin/hooks/register.js");

/// Private plugin bundle and socket directory for a single Claude launch.
pub struct ConnectionsUi {
    root: PathBuf,
    plugin: PathBuf,
}

impl ConnectionsUi {
    pub fn new(executable: &Path, storage: &Path) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| bundle_error())?
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ac-ui-{}-{timestamp:x}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .map_err(|_| bundle_error())?;
        let plugin = root.join("accordcode");
        let bundle = Self { root, plugin };
        bundle.write_plugin(executable, storage)?;
        Ok(bundle)
    }

    pub fn path(&self) -> &Path {
        &self.plugin
    }

    pub fn socket_path(&self) -> PathBuf {
        self.root.join("sock")
    }

    fn write_plugin(&self, executable: &Path, storage: &Path) -> Result<()> {
        let socket = self.socket_path();
        let argv = json!([
            executable.to_str().ok_or_else(bundle_error)?,
            "connections",
            storage.to_str().ok_or_else(bundle_error)?,
            "--rpc-socket",
            socket.to_str().ok_or_else(bundle_error)?
        ]);
        fs::create_dir_all(self.plugin.join(".claude-plugin")).map_err(|_| bundle_error())?;
        fs::create_dir(self.plugin.join("hooks")).map_err(|_| bundle_error())?;
        fs::write(self.plugin.join(".claude-plugin/plugin.json"), MANIFEST)
            .map_err(|_| bundle_error())?;
        fs::write(self.plugin.join("hooks/hooks.json"), HOOKS).map_err(|_| bundle_error())?;
        let configuration = format!("const relayArgv = {argv};\n{SCRIPT}");
        fs::write(self.plugin.join("hooks/register.js"), configuration).map_err(|_| bundle_error())
    }
}

impl Drop for ConnectionsUi {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn bundle_error() -> AccordError {
    AccordError {
        kind: ErrorKind::Transport,
        message: "Cannot prepare the private AccordCode connections panel".to_owned(),
    }
}
