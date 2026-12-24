use super::*;

impl<B, E> OAuthFlowManager<B, E>
where
    B: SecretBackend + Send + Sync + 'static,
    E: OAuthFlowEventSink,
{
    pub fn new(root: PathBuf, secrets: B, events: E) -> Self {
        Self {
            inner: Arc::new(OAuthFlowInner {
                root,
                secrets,
                events,
                listeners: Mutex::new(HashMap::new()),
                device_start: tokio::sync::Mutex::new(()),
                window_callback: Mutex::new(None),
                mutation: Mutex::new(()),
            }),
        }
    }

    /// Serialize only creation of device challenges. A slow issuer must not
    /// stall unrelated account edits or cancellation of an existing poll.
    pub(crate) fn claim_device_start(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        self.inner.device_start.try_lock().ok()
    }

    pub fn report_diagnostic(&self, login_id: &str, diagnostic: OAuthFlowDiagnostic) {
        shared::report_diagnostic(self.inner.as_ref(), login_id, diagnostic, now_ms());
    }

    pub fn advance_diagnostic(
        &self,
        login_id: &str,
        progress: &mut OAuthFlowProgress,
        stage: OAuthFlowStage,
    ) {
        self.report_diagnostic(login_id, progress.diagnostic(None));
        progress.advance(stage);
        self.report_diagnostic(login_id, progress.diagnostic(None));
    }

    #[cfg(test)]
    pub async fn start_for_account(
        &self,
        oauth: &CodexOAuthClient,
        target_account_id: Option<&str>,
        sign_in_proxy_id: Option<&str>,
    ) -> Result<OAuthFlowStart, OAuthFlowError> {
        self.start_for_account_on_route(oauth, target_account_id, sign_in_proxy_id, None, [0; 32])
            .await
    }

    #[cfg(test)]
    pub async fn start_for_account_on_route(
        &self,
        oauth: &CodexOAuthClient,
        target_account_id: Option<&str>,
        sign_in_proxy_id: Option<&str>,
        notes_account_id: Option<&str>,
        route_digest: [u8; 32],
    ) -> Result<OAuthFlowStart, OAuthFlowError> {
        self.start_scoped(
            oauth,
            SignInScope {
                target_account_id,
                sign_in_proxy_id,
                notes_account_id,
                route_digest,
                quota_owner: None,
                device_profile_id: None,
            },
        )
        .await
    }

    pub(crate) async fn start_scoped(
        &self,
        oauth: &CodexOAuthClient,
        scope: SignInScope<'_>,
    ) -> Result<OAuthFlowStart, OAuthFlowError> {
        let SignInScope {
            target_account_id,
            sign_in_proxy_id,
            notes_account_id,
            route_digest,
            quota_owner,
            device_profile_id,
        } = scope;
        let now_ms = now_ms();
        let client_kind = oauth.kind();
        for mut snapshot in load_snapshots(&self.inner.root)? {
            if snapshot.target_account_id.as_deref() != target_account_id {
                continue;
            }
            if snapshot.notes_account_id.as_deref() != notes_account_id {
                continue;
            }
            if snapshot.quota_owner.as_deref() != quota_owner {
                continue;
            }
            if snapshot.pending.client_kind() != client_kind {
                continue;
            }
            if snapshot.pending.is_device() && snapshot.pending.expires_at_ms() > now_ms {
                continue;
            }
            if !shared::reusable(
                &snapshot,
                client_kind,
                target_account_id,
                notes_account_id,
                now_ms,
            ) {
                self.inner.cleanup(&snapshot.login_id)?;
                continue;
            }
            if client_kind == super::super::oauth::OAuthClientKind::Codex {
                let port = callback_port(&snapshot.pending)?;
                if !super::super::oauth::CODEX_OAUTH_CALLBACK_PORTS.contains(&port) {
                    self.inner.cleanup(&snapshot.login_id)?;
                    continue;
                }
            }
            if snapshot.sign_in_route_digest != Some(route_digest)
                || snapshot.sign_in_proxy_id.as_deref() != sign_in_proxy_id
            {
                self.cancel(&snapshot.login_id).await?;
                continue;
            }
            {
                // Keep the read and optional write under the same lock so a
                // callback arriving during resume cannot be overwritten.
                let _guard = self.inner.lock();
                snapshot = read_snapshot(&self.inner.root, &snapshot.login_id)?;
                if !shared::reusable(
                    &snapshot,
                    client_kind,
                    target_account_id,
                    notes_account_id,
                    super::now_ms(),
                ) || snapshot.sign_in_route_digest != Some(route_digest)
                    || snapshot.sign_in_proxy_id.as_deref() != sign_in_proxy_id
                    || snapshot.quota_owner.as_deref() != quota_owner
                {
                    continue;
                }
                // A new draft retains its first reservation across reopens.
                if (target_account_id.is_some()
                    || notes_account_id.is_some()
                    || snapshot.device_profile_id.is_none())
                    && snapshot.device_profile_id.as_deref() != device_profile_id
                {
                    snapshot.device_profile_id = device_profile_id.map(str::to_owned);
                    write_snapshot(&self.inner.root, &snapshot)?;
                }
            }
            if snapshot.status == OAuthFlowStatus::CallbackReceived {
                return Ok(snapshot.start());
            }
            if lock(&self.inner.listeners).contains_key(&snapshot.login_id) {
                return Ok(snapshot.start());
            }
            if client_kind.is_local_callback() {
                let port = callback_port(&snapshot.pending)?;
                if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
                    self.spawn_listener(listener, snapshot.clone(), now_ms);
                    self.inner
                        .emit(&snapshot.login_id, OAuthFlowStatus::Pending);
                    return Ok(snapshot.start());
                }
            } else {
                return Ok(snapshot.start());
            }
        }

        let login_id = Uuid::new_v4().hyphenated().to_string();
        let (mut snapshot, listener) = shared::new_browser_attempt(
            oauth,
            login_id.clone(),
            now_ms,
            target_account_id,
            notes_account_id,
            sign_in_proxy_id,
        )
        .await?;
        snapshot.sign_in_route_digest = Some(route_digest);
        snapshot.quota_owner = quota_owner.map(str::to_owned);
        snapshot.device_profile_id = device_profile_id.map(str::to_owned);
        write_snapshot(&self.inner.root, &snapshot)?;
        if let Some(listener) = listener {
            self.spawn_listener(listener, snapshot.clone(), now_ms);
        }
        self.inner.emit(&login_id, OAuthFlowStatus::Pending);
        Ok(snapshot.start())
    }

    pub fn sign_in_route(
        &self,
        login_id: &str,
    ) -> Result<(Option<String>, Option<[u8; 32]>), OAuthFlowError> {
        let login_id = validate_login_id(login_id)?;
        let snapshot = read_snapshot(&self.inner.root, &login_id)?;
        if !snapshot.pending.is_device() && snapshot.sign_in_route_digest.is_none() {
            return Err(OAuthFlowError::new(
                OAuthFlowErrorCode::Expired,
                "Restart sign-in to confirm the current proxy route",
            )
            .for_login(&login_id));
        }
        Ok((snapshot.sign_in_proxy_id, snapshot.sign_in_route_digest))
    }

    pub fn quota_owner(&self, login_id: &str) -> Result<Option<String>, OAuthFlowError> {
        let id = validate_login_id(login_id)?;
        Ok(read_snapshot(&self.inner.root, &id)?.quota_owner)
    }

    pub fn allows_login_draft(&self, login_id: &str) -> Result<bool, OAuthFlowError> {
        let id = validate_login_id(login_id)?;
        let snapshot = read_snapshot(&self.inner.root, &id)?;
        Ok(snapshot.target_account_id.is_none()
            && snapshot.notes_account_id.is_none()
            && snapshot.quota_owner.is_none())
    }

    pub fn callback_proxy_hint(
        &self,
        login_id: &str,
    ) -> Result<Option<AccountProxyHint>, OAuthFlowError> {
        let snapshot = read_snapshot(&self.inner.root, &validate_login_id(login_id)?)?;
        Ok(snapshot
            .callback_proxy_hint
            .filter(|hint| {
                snapshot.status == OAuthFlowStatus::CallbackReceived
                    && matches!(hint, AccountProxyHint::LastSignIn { .. })
            })
            .and_then(|hint| hint.normalized()))
    }

    // Codex still completes via the loopback listener. Only a matching window
    // navigation can attach its route to that callback.
    pub fn observe_window_callback(&self, login_id: &str, url: &str, hint: AccountProxyHint) {
        *lock(&self.inner.window_callback) = Some(WindowCallback {
            login_id: login_id.to_owned(),
            digest: callback_digest(url),
            hint,
        });
    }

    pub async fn resume(&self, login_id: &str) -> Result<OAuthFlowStart, OAuthFlowError> {
        let login_id = validate_login_id(login_id)?;
        let snapshot = read_snapshot(&self.inner.root, &login_id)?;
        if snapshot.pending.expires_at_ms() <= now_ms() {
            self.inner.cleanup(&login_id)?;
            return Err(
                OAuthFlowError::new(OAuthFlowErrorCode::Expired, "OAuth login expired")
                    .for_login(&login_id),
            );
        }
        if snapshot.pending.is_device() {
            return Err(OAuthFlowError::new(
                OAuthFlowErrorCode::CallbackInvalid,
                "Device sign-in does not use a browser callback",
            )
            .for_login(&login_id));
        }
        if snapshot.pending.client_kind() == super::super::oauth::OAuthClientKind::Codex {
            let port = callback_port(&snapshot.pending)?;
            if !super::super::oauth::CODEX_OAUTH_CALLBACK_PORTS.contains(&port) {
                self.inner.cleanup(&login_id)?;
                return Err(OAuthFlowError::new(
                    OAuthFlowErrorCode::Expired,
                    "OAuth login must be restarted",
                )
                .for_login(&login_id));
            }
        }
        if snapshot.pending.client_kind().is_local_callback()
            && snapshot.status == OAuthFlowStatus::Pending
            && !lock(&self.inner.listeners).contains_key(&login_id)
        {
            let port = callback_port(&snapshot.pending)?;
            let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(|_| {
                OAuthFlowError::new(
                    OAuthFlowErrorCode::CallbackPortUnavailable,
                    "OAuth callback port is unavailable",
                )
                .for_login(&login_id)
            })?;
            self.spawn_listener(listener, snapshot.clone(), now_ms());
        }
        self.inner.emit(&login_id, snapshot.status);
        Ok(snapshot.start())
    }

    pub fn status(&self, login_id: &str) -> Result<OAuthFlowStart, OAuthFlowError> {
        let login_id = validate_login_id(login_id)?;
        read_snapshot(&self.inner.root, &login_id).map(|snapshot| snapshot.start())
    }

    pub fn device_status(&self, login_id: &str) -> Result<OAuthFlowStatus, OAuthFlowError> {
        let login_id = validate_login_id(login_id)?;
        let snapshot = read_snapshot(&self.inner.root, &login_id)?;
        if !snapshot.pending.is_device() {
            return Err(OAuthFlowError::new(
                OAuthFlowErrorCode::CallbackInvalid,
                "Not a device sign-in",
            ));
        }
        if snapshot.pending.expires_at_ms() <= now_ms()
            || (snapshot.status == OAuthFlowStatus::Pending
                && !lock(&self.inner.listeners).contains_key(&login_id))
        {
            // A pre-exchange poll cannot be resumed after process exit.
            return Ok(OAuthFlowStatus::Expired);
        }
        Ok(snapshot.status)
    }

    pub async fn start_device_poll(
        &self,
        snapshot: PendingSnapshot,
        poll: impl Future<Output = Option<String>> + Send + 'static,
    ) -> Result<(), OAuthFlowError> {
        if !snapshot.pending.is_device() || snapshot.status != OAuthFlowStatus::Pending {
            return Err(OAuthFlowError::new(
                OAuthFlowErrorCode::CallbackInvalid,
                "Invalid device sign-in",
            ));
        }
        for old in load_snapshots(&self.inner.root)? {
            if old.pending.is_device()
                && (old.pending.expires_at_ms() <= now_ms()
                    || old.target_account_id == snapshot.target_account_id)
            {
                self.cancel(&old.login_id).await?;
            }
        }
        write_snapshot(&self.inner.root, &snapshot)?;
        let login_id = snapshot.login_id;
        let inner = Arc::clone(&self.inner);
        let (shutdown, stop) = oneshot::channel();
        let (start, ready) = oneshot::channel();
        let id = login_id.clone();
        let task = tokio::spawn(async move {
            if ready.await.is_ok() {
                tokio::select! {
                    biased;
                    _ = stop => (),
                    result = poll => {
                        let now = now_ms();
                        let saved = result.as_deref().is_some_and(|value| {
                            shared::store_device_checkpoint(inner.as_ref(), &id, value, now).is_ok()
                        });
                        if !saved {
                            let status = if now >= snapshot.pending.expires_at_ms() {
                                OAuthFlowStatus::Expired
                            } else {
                                OAuthFlowStatus::Failed
                            };
                            let _ = shared::finish(inner.as_ref(), &id, status);
                        }
                    }
                }
            }
            lock(&inner.listeners).remove(&id);
        });
        lock(&self.inner.listeners).insert(
            login_id.clone(),
            ListenerControl {
                shutdown: Some(shutdown),
                task,
            },
        );
        self.inner.emit(&login_id, OAuthFlowStatus::Pending);
        let _ = start.send(());
        Ok(())
    }

    pub async fn submit_window_callback(
        &self,
        login_id: &str,
        callback_url: &str,
        proxy_hint: Option<AccountProxyHint>,
    ) -> Result<(), OAuthFlowError> {
        let login_id = validate_login_id(login_id)?;
        shared::accept_callback_with_proxy_hint(
            self.inner.as_ref(),
            &login_id,
            callback_url,
            now_ms(),
            proxy_hint,
        )?;
        self.stop_listener(&login_id).await;
        Ok(())
    }

    pub fn exchange_material(
        &self,
        login_id: &str,
    ) -> Result<OAuthExchangeMaterial, OAuthFlowError> {
        let login_id = validate_login_id(login_id)?;
        shared::exchange_material(self.inner.as_ref(), &login_id, now_ms())
    }

    pub fn store_exchange_checkpoint(
        &self,
        login_id: &str,
        encoded: &str,
    ) -> Result<(), OAuthFlowError> {
        let login_id = validate_login_id(login_id)?;
        shared::store_exchange_checkpoint(self.inner.as_ref(), &login_id, encoded, now_ms())
    }

    pub async fn cancel(&self, login_id: &str) -> Result<(), OAuthFlowError> {
        let login_id = validate_login_id(login_id)?;
        self.stop_listener(&login_id).await;
        self.inner.clear_window_callback(&login_id);
        shared::finish(self.inner.as_ref(), &login_id, OAuthFlowStatus::Canceled)
    }

    pub async fn complete(&self, login_id: &str) -> Result<(), OAuthFlowError> {
        let login_id = validate_login_id(login_id)?;
        self.stop_listener(&login_id).await;
        shared::finish(self.inner.as_ref(), &login_id, OAuthFlowStatus::Completed)
    }

    #[cfg(test)]
    pub async fn shutdown(&self) {
        let controls = {
            let mut listeners = lock(&self.inner.listeners);
            listeners
                .drain()
                .map(|(_, control)| control)
                .collect::<Vec<_>>()
        };
        for mut control in controls {
            if let Some(shutdown) = control.shutdown.take() {
                let _ = shutdown.send(());
            }
            let _ = control.task.await;
        }
    }

    fn spawn_listener(&self, listener: TcpListener, snapshot: PendingSnapshot, started_at_ms: u64) {
        let login_id = snapshot.login_id.clone();
        let inner = Arc::clone(&self.inner);
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let (start_tx, start_rx) = oneshot::channel();
        let task_login_id = login_id.clone();
        let task = tokio::spawn(async move {
            if start_rx.await.is_ok() {
                run_listener(
                    Arc::clone(&inner),
                    listener,
                    snapshot,
                    started_at_ms,
                    shutdown_rx,
                )
                .await;
            }
            lock(&inner.listeners).remove(&task_login_id);
        });
        lock(&self.inner.listeners).insert(
            login_id,
            ListenerControl {
                shutdown: Some(shutdown_tx),
                task,
            },
        );
        let _ = start_tx.send(());
    }

    async fn stop_listener(&self, login_id: &str) {
        let control = lock(&self.inner.listeners).remove(login_id);
        if let Some(mut control) = control {
            if let Some(shutdown) = control.shutdown.take() {
                let _ = shutdown.send(());
            }
            let _ = control.task.await;
        }
    }
}
