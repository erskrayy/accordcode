// Included in server.rs; guarded by authenticated loopback-admin POST checks.
// Only the native shell receives the HTTPS browser launch URL. Tokens, the
// verifier, callback code and nonce validation stay inside the Rust runtime.
struct PlanFlow {
    id: String,
    expires: Instant,
    cancelled: watch::Sender<bool>,
    signin: Option<accordcode_gateway::plan_lease::Signin>,
}
async fn plan_oauth(
    state: &Arc<AppState>,
    action: &str,
    body: Value,
) -> std::result::Result<Resp, Resp> {
    use accordcode_gateway::plan_lease;
    let obj = body
        .as_object()
        .ok_or_else(|| bad_request("Expected OAuth request"))?;
    let profile_id = || {
        obj.get("profile_id")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_request("Expected profile_id"))
            .and_then(connection_id)
    };
    match action {
        "start" => {
            if obj.keys().any(|k| k != "profile_id") {
                return Err(bad_request("Expected optional profile_id"));
            }
            let id = match obj.get("profile_id") {
                None | Some(Value::Null) => None,
                _ => Some(profile_id()?),
            };
            let mut slot = state.plan_pending.lock().await;
            if slot.as_ref().is_some_and(|p| p.expires > Instant::now()) {
                return Err(bad_request(
                    "Finish or cancel the current ChatGPT sign-in first",
                ));
            }
            if let Some(old) = slot.take() {
                let _ = old.cancelled.send(true);
            }
            let (url, signin) = plan_lease::start(&state.platform.store, id)
                .await
                .map_err(accord_error)?;
            let mut bytes = [0u8; 32];
            aws_lc_rs::rand::fill(&mut bytes).map_err(|_| bad_request("Cannot start sign-in"))?;
            let flow_id = hex(&bytes);
            let (cancelled, _) = watch::channel(false);
            *slot = Some(PlanFlow {
                id: flow_id.clone(),
                expires: Instant::now() + Duration::from_secs(180),
                cancelled,
                signin: Some(signin),
            });
            drop(slot);
            let weak = Arc::downgrade(state);
            let expires_id = flow_id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(180)).await;
                if let Some(s) = weak.upgrade() {
                    let mut slot = s.plan_pending.lock().await;
                    if slot.as_ref().is_some_and(|p| p.id == expires_id) && let Some(old) = slot.take() {
                        let _ = old.cancelled.send(true);
                    }
                }
            });
            Ok(json_response(
                StatusCode::OK,
                json!({"authorization_url":url,"flow_id":flow_id,"expires_in":180}),
            ))
        }
        "finish" | "cancel" => {
            let id = obj
                .get("flow_id")
                .and_then(Value::as_str)
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(|| bad_request("Invalid sign-in request"))?;
            if obj.len() != 1 {
                return Err(bad_request("Unexpected OAuth fields"));
            }
            let mut slot = state.plan_pending.lock().await;
            let flow = slot
                .as_mut()
                .filter(|p| p.id == id && p.expires > Instant::now())
                .ok_or_else(|| bad_request("Sign-in expired or already used"))?;
            if action == "cancel" {
                let _ = flow.cancelled.send(true);
                slot.take();
                return Ok(json_response(
                    StatusCode::OK,
                    json!({"ok":true,"cancelled":true}),
                ));
            }
            let signin = flow
                .signin
                .take()
                .ok_or_else(|| bad_request("This sign-in is already finishing"))?;
            let cancel = flow.cancelled.subscribe();
            drop(slot);
            let result = plan_lease::finish(&state.platform.store, signin, cancel).await;
            let mut slot = state.plan_pending.lock().await;
            if slot.as_ref().is_some_and(|p| p.id == id) {
                slot.take();
            }
            let completed = result.map_err(accord_error)?;
            Ok(json_response(
                StatusCode::OK,
                json!({"ok":true,"profile_id":completed.id.as_str(),"catalog_ready":completed.catalog_ready}),
            ))
        }
        "signout" => {
            if obj.len() != 1 {
                return Err(bad_request("Expected profile_id"));
            }
            let id = profile_id()?;
            let confirmed = plan_lease::signout(&state.platform.store, &id)
                .await
                .map_err(accord_error)?;
            Ok(json_response(
                StatusCode::OK,
                json!({"ok":true,"revocation_confirmed":confirmed}),
            ))
        }
        _ => Err(bad_request("Unknown ChatGPT OAuth operation")),
    }
}
