use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use accordcode_domain::{
    AccordError, ConnectionId, ConnectionProfile, ConnectionStore, ModelCache, ModelInfo, Result,
};
use accordcode_gateway::{ModelFetch, fetch_models_with_key};

use crate::{
    config::{AppConfig, ConfigStore, Price},
    connections::Store,
    session::unix_seconds,
};

/// Use only metadata belonging to this connection and selected model.
pub fn context_window(profile: &ConnectionProfile, model: &str, fallback: u64) -> (u64, bool) {
    profile
        .model_cache
        .as_ref()
        .and_then(|cache| cache.models.iter().find(|info| info.id == model))
        .and_then(|info| info.context_window)
        .filter(|window| (1_000..=100_000_000).contains(window))
        .map_or((fallback.max(1_000), false), |window| (window, true))
}

pub fn apply_prices(config: &mut AppConfig, models: &[ModelInfo]) {
    for model in models {
        let Some(price_in) = model.price_in else {
            continue;
        };
        let price_out = model.price_out.unwrap_or(price_in);
        let (input, output) = if price_in > 0.0 && price_in < 0.01 {
            (price_in * 1_000_000.0, price_out * 1_000_000.0)
        } else {
            (price_in, price_out)
        };
        config.prices.insert(
            model.id.clone(),
            Price {
                input_per_million: input,
                output_per_million: output,
                cached_input_per_million: None,
                cache_write_per_million: None,
            },
        );
    }
}

pub fn model_ids_with_preferred(models: &[ModelInfo], preferred: Option<&str>) -> Vec<String> {
    let mut ids: Vec<String> = models.iter().map(|model| model.id.clone()).collect();
    let default_id = preferred
        .filter(|id| ids.iter().any(|candidate| candidate == id))
        .map(str::to_owned)
        .or_else(|| {
            models
                .iter()
                .find(|model| model.free)
                .map(|model| model.id.clone())
        })
        .or_else(|| ids.first().cloned());
    if let Some(default_id) = default_id
        && let Some(position) = ids.iter().position(|id| id == &default_id)
    {
        let id = ids.remove(position);
        ids.insert(0, id);
    }
    ids
}

pub async fn refresh_connection(
    store: &Store,
    id: &ConnectionId,
    config_store: Option<&ConfigStore>,
) -> Result<ModelFetch> {
    if store
        .get(id)?
        .is_some_and(|p| matches!(p.auth, accordcode_domain::Auth::ChatGptPlan(_)))
    {
        return accordcode_gateway::refresh_catalog(store.shared(), id).await;
    }
    let lease = store.acquire(id)?;
    let profile = lease.profile().clone();
    let fetch = fetch_models_with_key(
        &profile.base_url,
        profile.protocol,
        profile.client_profile,
        &profile.headers,
        lease.secret(),
    )
    .await?;
    drop(lease);
    // Reload right before saving so a concurrent user model change is not
    // overwritten by a stale profile captured before the network fetch.
    let latest = store.get(id)?.unwrap_or(profile);
    let mut updated = latest;
    let preferred = updated.model_ids.first().map(String::as_str);
    updated.model_cache = Some(ModelCache {
        models: fetch.models.clone(),
        fetched_at: unix_seconds(),
    });
    updated.model_ids = model_ids_with_preferred(&fetch.models, preferred);
    if updated.model_ids.is_empty() {
        return Err(AccordError::invalid("Model list was empty"));
    }
    store.save(&updated, None)?;
    if let Some(config_store) = config_store {
        let mut config = config_store.load().unwrap_or_default();
        apply_prices(&mut config, &fetch.models);
        let _ = config_store.save(&config);
    }
    Ok(fetch)
}

pub fn cache_models(profile: &ConnectionProfile) -> Vec<ModelInfo> {
    // Editing the manual/default model does not invalidate fetched metadata.
    // List every routable ID, in configured order, without losing cache-only
    // IDs or silently hiding a custom model when a cache is present.
    let cached = profile
        .model_cache
        .as_ref()
        .map_or(&[][..], |c| c.models.as_slice());
    let metadata: HashMap<_, _> = cached.iter().map(|m| (m.id.as_str(), m)).collect();
    let mut seen = HashSet::new();
    profile
        .model_ids
        .iter()
        .chain(cached.iter().map(|m| &m.id))
        .filter(|id| seen.insert(id.as_str()))
        .map(|id| {
            metadata
                .get(id.as_str())
                .map(|info| (**info).clone())
                .unwrap_or_else(|| ModelInfo {
                    display_name: None,
                    id: id.clone(),
                    context_window: None,
                    price_in: None,
                    price_out: None,
                    free: false,
                })
        })
        .collect()
}

pub fn spawn_startup_refresh(
    store: Arc<Store>,
    config_store: Arc<ConfigStore>,
    sender: tokio::sync::mpsc::UnboundedSender<Result<String>>,
) {
    tokio::spawn(async move {
        let profiles = match store.list() {
            Ok(profiles) => profiles,
            Err(_) => return,
        };
        for profile in profiles {
            // Entitlements are fetched on explicit sign-in/switch/use only.
            if matches!(profile.auth, accordcode_domain::Auth::ChatGptPlan(_)) {
                continue;
            }
            match refresh_connection(&store, &profile.id, Some(&config_store)).await {
                Ok(fetch) => {
                    let _ = sender.send(Ok(format!(
                        "{}: {} models refreshed",
                        profile.name,
                        fetch.models.len()
                    )));
                }
                Err(error) if error.kind == accordcode_domain::ErrorKind::Cancelled => {}
                Err(_) => {}
            }
        }
    });
}

#[cfg(test)]
mod context_window_tests {
    use super::*;
    use accordcode_domain::{ApiProtocol, Auth, ClientProfile};

    #[test]
    fn selected_model_limit_and_fallback_are_connection_scoped() {
        let mut profile = ConnectionProfile {
            id: "test".to_owned().try_into().unwrap(),
            name: "test".into(),
            base_url: "https://example.invalid/v1".into(),
            protocol: ApiProtocol::OpenAiChatCompletions,
            client_profile: ClientProfile::default(),
            auth: Auth::ApiKey("fake".to_owned().try_into().unwrap()),
            model_ids: vec!["m".into()],
            headers: Default::default(),
            model_cache: Some(ModelCache {
                models: vec![ModelInfo {
                    display_name: None,
                    id: "m".into(),
                    context_window: Some(32768),
                    price_in: None,
                    price_out: None,
                    free: false,
                }],
                fetched_at: 0,
            }),
        };
        // A hand-entered default can coexist with an already-cached catalog.
        profile.model_ids = vec!["manual".into(), "m".into()];
        let listed = cache_models(&profile);
        assert_eq!(
            listed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["manual", "m"]
        );
        assert_eq!(listed[0].context_window, None);
        assert_eq!(listed[1].context_window, Some(32768));
        profile.model_ids.pop();
        assert_eq!(cache_models(&profile), listed);
        assert_eq!(context_window(&profile, "m", 128000), (32768, true));
        assert_eq!(context_window(&profile, "other", 128000), (128000, false));
        profile.model_cache.as_mut().unwrap().models[0].context_window = Some(2);
        assert_eq!(context_window(&profile, "m", 128000), (128000, false));
    }
}
