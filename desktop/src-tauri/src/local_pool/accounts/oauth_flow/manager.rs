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
                window_callback: Mutex::new(None),
                mutation: Mutex::new(()),
            }),
        }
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

    pub async fn start_for_account(
        &self,
        oauth: &CodexOAuthClient,
        target_account_id: Option<&str>,
        sign_in_proxy_id: Option<&str>,
    ) -> Result<OAuthFlowStart, OAuthFlowError> {
        self.start_for_account_with_notes(oauth, target_account_id, sign_in_proxy_id, None)
            .await
    }

    pub async fn start_for_account_with_notes(
        &self,
        oauth: &CodexOAuthClient,
        target_account_id: Option<&str>,
        sign_in_proxy_id: Option<&str>,
        notes_account_id: Option<&str>,
    ) -> Result<OAuthFlowStart, OAuthFlowError> {
        let now_ms = now_ms();
        let client_kind = oauth.kind();
        for mut snapshot in load_snapshots(&self.inner.root)? {
            if snapshot.target_account_id.as_deref() != target_account_id {
                continue;
            }
            if snapshot.notes_account_id.as_deref() != notes_account_id {
                continue;
            }
            if snapshot.pending.client_kind() != client_kind {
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
            if align_sign_in_proxy(&mut snapshot, sign_in_proxy_id) {
                write_snapshot(&self.inner.root, &snapshot)?;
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

        let (listener, port) = if client_kind.is_local_callback() {
            let listener = if client_kind == super::super::oauth::OAuthClientKind::Siwc {
                TcpListener::bind(("127.0.0.1", 0)).await.map_err(|_| {
                    OAuthFlowError::new(
                        OAuthFlowErrorCode::ListenerUnavailable,
                        "SIWC loopback listener is unavailable",
                    )
                })?
            } else {
                bind_callback_listener().await?
            };
            let port = listener
                .local_addr()
                .map_err(|_| {
                    OAuthFlowError::new(
                        OAuthFlowErrorCode::ListenerUnavailable,
                        "OAuth callback listener address is unavailable",
                    )
                })?
                .port();
            (Some(listener), port)
        } else {
            (None, 0)
        };
        let login_id = Uuid::new_v4().hyphenated().to_string();
        let snapshot = shared::new_attempt(
            oauth,
            login_id.clone(),
            port,
            now_ms,
            target_account_id,
            notes_account_id,
            sign_in_proxy_id,
        )?;
        write_snapshot(&self.inner.root, &snapshot)?;
        if let Some(listener) = listener {
            self.spawn_listener(listener, snapshot.clone(), now_ms);
        }
        self.inner.emit(&login_id, OAuthFlowStatus::Pending);
        Ok(snapshot.start())
    }

    pub fn sign_in_proxy_id(&self, login_id: &str) -> Result<Option<String>, OAuthFlowError> {
        let login_id = validate_login_id(login_id)?;
        Ok(read_snapshot(&self.inner.root, &login_id)?.sign_in_proxy_id)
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

fn align_sign_in_proxy(snapshot: &mut PendingSnapshot, sign_in_proxy_id: Option<&str>) -> bool {
    let Some(proxy_id) = sign_in_proxy_id else {
        return false;
    };
    if snapshot.status == OAuthFlowStatus::CallbackReceived
        || snapshot.sign_in_proxy_id.as_deref() == Some(proxy_id)
    {
        return false;
    }
    snapshot.sign_in_proxy_id = Some(proxy_id.to_string());
    true
}
