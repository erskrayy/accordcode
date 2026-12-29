use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use accordcode_connections::FileConnectionStore;
use accordcode_domain::{
    ApiProtocol, ClientAdapter, ConnectionId, ConnectionStore, ReasoningEffort, SecretStore,
};
use accordcode_gateway::{ClientAdapters, effective_reasoning_effort};
use serde::{Deserialize, Serialize};

use crate::protocol::looks_sensitive;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Client {
    Codex,
    Claude,
    #[serde(rename = "opencode")]
    OpenCode,
}

impl Client {
    fn program(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::OpenCode => "opencode",
        }
    }

    // A project-relative PATH entry must never resolve the client. The caller
    // supplies a trusted system PATH, not an executable or flags in the RPC.
    pub(crate) fn executable(self, cwd: &Path) -> Option<PathBuf> {
        env::split_paths(&trusted_path(cwd)).find_map(|dir| {
            if !dir.is_absolute() {
                return None;
            }
            let path = dir.join(self.program());
            let target = path.canonicalize().ok()?;
            let meta = target.metadata().ok()?;
            (meta.is_file() && meta.permissions().mode() & 0o111 != 0 && !target.starts_with(cwd))
                .then_some(path)
        })
    }
}

pub(crate) fn trusted_path(cwd: &Path) -> std::ffi::OsString {
    let path = env::var_os("PATH").unwrap_or_default();
    env::join_paths(env::split_paths(&path).filter(|dir| {
        dir.is_absolute() && fs::canonicalize(dir).is_ok_and(|d| !d.starts_with(cwd))
    }))
    .unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Catalog {
    pub native: Vec<NativeClient>,
    pub api: Vec<ApiConnection>,
    pub store_available: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NativeClient {
    pub client: Client,
    pub installed: bool,
    pub auth: &'static str,
    pub billing: &'static str,
    pub approvals: &'static str,
    pub resume: &'static str,
    pub model_selection: &'static str,
    pub tool_events: bool,
    pub usage: &'static str,
    pub cancel: bool,
    pub council: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ApiConnection {
    pub connection_id: ConnectionId,
    pub protocol: ApiProtocol,
    pub supported: bool,
    pub auth: &'static str,
    pub billing: &'static str,
    pub usage: &'static str,
    pub approvals: bool,
    pub resume: bool,
    pub cancel: bool,
    pub models: Vec<ApiModel>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ApiModel {
    pub id: String,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    pub reasoning_effort: bool,
    pub max_output: Option<u64>,
}

pub(crate) fn safe_model(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && !id.starts_with('-')
        && !id.contains("..")
        && !id.starts_with('/')
        && !looks_sensitive(id)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:@-+".contains(&b))
}

pub(crate) fn discover<S: SecretStore>(
    cwd: &Path,
    store: Option<&FileConnectionStore<S>>,
) -> Catalog {
    let native = [Client::Codex, Client::Claude, Client::OpenCode]
        .into_iter()
        .map(|client| {
            let negotiated = client == Client::OpenCode;
            NativeClient {
                client,
                installed: client.executable(cwd).is_some(),
                auth: if negotiated {
                    "configured_providers"
                } else {
                    "client_login_or_api_key"
                },
                billing: "client_managed_unknown",
                approvals: "once_or_deny",
                resume: if negotiated {
                    "negotiated"
                } else {
                    "session_id"
                },
                model_selection: if negotiated { "negotiated" } else { "client" },
                tool_events: true,
                usage: "if_reported",
                cancel: true,
                council: false,
            }
        })
        .collect();

    // No keychain access, network probes, client execution or secret references.
    let profiles = store.and_then(|s| s.list().ok());
    let mut result = Catalog {
        native,
        api: Vec::new(),
        store_available: profiles.is_some(),
    };
    if let (Some(store), Some(profiles)) = (store, profiles) {
        for profile in profiles {
            if looks_sensitive(profile.id.as_str()) {
                continue;
            }
            let Ok(metadata) = store.effective_catalog(&profile.id) else {
                result.store_available = false;
                continue;
            };
            let models = profile
                .model_ids
                .iter()
                .filter(|id| !looks_sensitive(id))
                .map(|id| {
                    let info = metadata.get(id);
                    ApiModel {
                        id: id.clone(),
                        tools: info.and_then(|m| m.tools),
                        vision: info.and_then(|m| m.vision),
                        reasoning_effort: info.and_then(|m| m.reasoning) != Some(false)
                            && effective_reasoning_effort(&profile, id, ReasoningEffort::Low)
                                == ReasoningEffort::Low,
                        max_output: info.and_then(|m| m.max_output),
                    }
                })
                .collect();
            result.api.push(ApiConnection {
                connection_id: profile.id,
                protocol: profile.protocol,
                supported: ClientAdapters.supports(profile.protocol, profile.client_profile),
                auth: "stored_api_key",
                billing: "endpoint_managed_unknown",
                usage: "if_reported",
                approvals: false,
                resume: false,
                cancel: true,
                models,
            });
        }
    }
    result
}
