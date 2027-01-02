mod anthropic;
mod deepseek_replay;
pub mod plan_lease;
pub use deepseek_replay::{DeepSeekReplayMode, DeepSeekTurn};
pub mod headers;
mod oauth;
mod openai_chat;
mod openai_responses;
mod private;
mod probe;
pub use private::TransportUpdate;
mod profiles;
mod routing;
mod server;
mod session;
mod sse;
mod transport;

pub use oauth::{
    OAuthAuthorization, OpenRouterOAuth, PendingHeadlessOpenRouterOAuth, PendingOpenRouterOAuth,
};
pub use profiles::{
    ClientAdapters, effective_reasoning_effort, is_official_deepseek_chat, reasoning_efforts,
    validate_native_claude,
};
pub use session::LocalGateway;
pub use transport::HttpModelTransport;

pub use probe::{
    ModelFetch, ModelMetadata, check_connection, check_connection_detailed, fetch_catalog_with_key,
    fetch_exact_catalog_with_key, fetch_models_with_key, fetch_plan_catalog, parse_catalog,
    parse_models, plan_model_ids, refresh_catalog,
};

pub mod siwc;
