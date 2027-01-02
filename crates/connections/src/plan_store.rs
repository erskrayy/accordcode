// OAuth data is an opaque encrypted-keyring value. Only plan_lease decodes it.
// Generic key backup, rekey, editing and raw lease APIs cannot expose this record.
impl<S: SecretStore> FileConnectionStore<S> {
    pub fn plan_host_id(&self, generated: &str) -> Result<String> {
        let valid = |id: &str| {
            id.starts_with("urn:uuid:")
                && id.len() == 45
                && id[9..].bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
        };
        if !valid(generated) {
            return Err(AccordError::invalid("Invalid host identifier"));
        }
        let _lock = self.acquire_file_lock()?;
        let path = self.inner.directory.join(".chatgpt-host");
        private_file(&path)?;
        if path.exists() {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(O_NOFOLLOW | O_NONBLOCK)
                .open(path)
                .map_err(|_| storage_error("Cannot read ChatGPT host identifier"))?;
            let mut s = String::new();
            file.take(46)
                .read_to_string(&mut s)
                .map_err(|_| storage_error("Invalid ChatGPT host identifier"))?;
            if !valid(&s) {
                return Err(storage_error("Invalid saved ChatGPT host identifier"));
            }
            return Ok(s);
        }
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(O_NOFOLLOW)
            .open(path)
            .map_err(|_| storage_error("Cannot save ChatGPT host identifier"))?;
        f.write_all(generated.as_bytes())
            .and_then(|_| f.sync_all())
            .and_then(|_| File::open(&self.inner.directory)?.sync_all())
            .map_err(|_| storage_error("Cannot save ChatGPT host identifier"))?;
        Ok(generated.into())
    }
    /// Serialize refresh, reauthorization and revocation per registration across processes.
    /// Always take in a blocking worker, before any metadata lock.
    pub fn plan_lock(&self, id: &ConnectionId) -> Result<File> {
        let path = self
            .inner
            .directory
            .join(format!(".chatgpt-{}.lock", id.as_str()));
        let f = open_private_lock(&path)?;
        f.lock()
            .map_err(|_| storage_error("Cannot lock ChatGPT registration"))?;
        revalidate_lock(&path, &f)?;
        Ok(f)
    }
    /// Caller holds plan_lock to forbid new leases while disconnecting.
    pub fn ensure_plan_idle(&self, id: &ConnectionId) -> Result<()> {
        self.ensure_no_active_connection_lease(id).map_err(|_| {
            storage_error("Stop active tasks for this ChatGPT account before signing out")
        })
    }
    pub fn plan_record(&self, id: &ConnectionId) -> Result<(ConnectionProfile, SecretValue)> {
        let (state, _lock) = self.locked_state()?;
        let p = state
            .document
            .connections
            .iter()
            .find(|p| &p.id == id && matches!(p.auth, Auth::ChatGptPlan(_)))
            .ok_or_else(|| AccordError::invalid("Unknown ChatGPT connection"))?
            .clone();
        let blob = self
            .inner
            .secrets
            .read(secret_ref(&p)?)?
            .ok_or_else(|| storage_error("ChatGPT keyring record is unavailable"))?;
        crate::secrets::validate_for_ref(secret_ref(&p)?, &blob)?;
        Ok((p, blob))
    }
    /// Replace a protected record and visible model choices as one journaled transaction.
    /// An older callback never overwrites a newer sign-in/sign-out.
    pub fn set_plan_record(
        &self,
        id: &ConnectionId,
        old: Option<&Auth>,
        name: String,
        models: Vec<String>,
        signed_in: bool,
        record: &SecretValue,
    ) -> Result<ConnectionProfile> {
        let (mut state, _file) = self.locked_state()?;
        let mut next = state.document.clone();
        let previous = next.connections.iter().find(|p| &p.id == id).cloned();
        if previous.as_ref().map(|p| &p.auth) != old
            || old.is_some_and(|a| !matches!(a, Auth::ChatGptPlan(_)))
        {
            return Err(storage_error(
                "ChatGPT registration changed; start sign-in again",
            ));
        }
        let k = SecretRef::try_from(format!(
            "siwc-{}-{}",
            if signed_in { "in" } else { "out" },
            random_id()?
        ))?;
        crate::secrets::validate_for_ref(&k, record)?;
        let p = ConnectionProfile {
            id: id.clone(),
            name,
            model_ids: models,
            auth: Auth::ChatGptPlan(k.clone()),
            base_url: "https://api.openai.com/v1".into(),
            protocol: ApiProtocol::OpenAiResponses,
            client_profile: ClientProfile::Default,
            headers: Default::default(),
            model_cache: None,
        };
        validate_profile(&p)?;
        let mut journal = next.clone();
        journal.pending_cleanup.push(k.clone());
        self.persist(&mut state, journal)?;
        if self.inner.secrets.write(&k, record).is_err() {
            let _ = self.clean_pending(&mut state);
            return Err(storage_error(
                "Cannot save ChatGPT account in the OS keyring",
            ));
        }
        if let Some(old) = previous {
            next.pending_cleanup.push(secret_ref(&old)?.clone());
        }
        next.connections.retain(|prev| &prev.id != id);
        next.connections.push(p.clone());
        next.catalogs.remove(id);
        next.model_overrides.remove(id);
        if !signed_in && next.selected_connection.as_ref() == Some(id) {
            next.selected_connection = None;
        }
        self.persist(&mut state, next)?;
        self.clean_pending(&mut state).map_err(|_| {
            storage_error(
                "ChatGPT account saved; previous secure-store record cleanup remains pending",
            )
        })?;
        Ok(p)
    }
    /// One overwrite of the keyring item commits a rotated token pair. Metadata
    /// stays unchanged. Caller holds plan_lock and checked refresh-grant identity.
    pub fn refresh_plan_record(&self, p: &ConnectionProfile, record: &SecretValue) -> Result<()> {
        let (state, _lock) = self.locked_state()?;
        if !matches!(p.auth, Auth::ChatGptPlan(_))
            || !state
                .document
                .connections
                .iter()
                .any(|v| v.id == p.id && v.auth == p.auth)
        {
            return Err(storage_error("ChatGPT registration changed during refresh"));
        }
        let k = secret_ref(p)?;
        crate::secrets::validate_for_ref(k, record)?;
        self.inner.secrets.write(k, record)
    }
    pub fn plan_discovery_lease(
        &self,
        p: &ConnectionProfile,
        access: SecretValue,
    ) -> Result<(ConnectionLease<S>, CatalogSnapshot)> {
        let (mut state, _lock) = self.locked_state()?;
        let profile = state
            .document
            .connections
            .iter()
            .find(|v| v.id == p.id && v.auth == p.auth && matches!(v.auth, Auth::ChatGptPlan(_)))
            .cloned()
            .ok_or_else(|| storage_error("ChatGPT registration changed before use"))?;
        validate_profile(&profile)?;
        let snap = CatalogSnapshot {
            profile: profile.clone(),
            catalog: state.document.catalogs.get(&p.id).cloned(),
        };
        Ok((self.make_lease(&mut state, profile, access)?, snap))
    }
}
