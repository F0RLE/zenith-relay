use super::snapshot::validate_snapshot;
use super::*;
use std::path::Path;
use zenith_relay_core::accounts::{
    ParsedImport, parse_import, parse_import_documents_for_snapshot, parse_import_for_snapshot,
};

fn bind_prepared_items(
    session_id: &str,
    items: &mut [ParsedImportItem],
    preview: &ImportPreview,
) -> Result<(), ImportSessionError> {
    let rows = preview.rows.iter().filter(|row| row.selectable);
    if rows.clone().count() != items.len() {
        return Err(ImportSessionError::new(
            ImportSessionErrorCode::SnapshotMismatch,
            "prepared import preview does not match its secret",
        )
        .for_session(session_id));
    }
    for (item, row) in items.iter_mut().zip(rows) {
        item.item_id.clone_from(&row.item_id);
    }
    Ok(())
}

impl<B: SecretBackend> ImportSessionStore<B> {
    pub fn new(root: PathBuf, secrets: B) -> Self {
        Self { root, secrets }
    }

    pub fn start(
        &self,
        content: &str,
        source_file: Option<&str>,
    ) -> Result<ImportSession, ImportSessionError> {
        let session_id = Uuid::new_v4().hyphenated().to_string();
        self.start_with_id(&session_id, content, source_file)
    }

    pub fn start_documents(
        &self,
        documents: &[String],
    ) -> Result<ImportSession, ImportSessionError> {
        if let [document] = documents {
            return self.start(document.trim(), None);
        }
        let (parsed, content) = parse_import_documents_for_snapshot(documents)?;
        self.start_parsed(
            Uuid::new_v4().hyphenated().to_string(),
            &content,
            parsed,
            None,
        )
    }

    pub fn resume(&self, session_id: &str) -> Result<ImportSession, ImportSessionError> {
        let session_id = validate_session_id(session_id)?;
        let snapshot = match read_snapshot(&self.root, &session_id, true) {
            Ok(snapshot) => snapshot,
            Err(error) if error.code == ImportSessionErrorCode::SessionNotFound => {
                read_snapshot(&self.root, &session_id, false)?
            }
            Err(error) => return Err(error),
        };
        let content = self.load_secret(&snapshot.secret_ref, &session_id)?;
        let mut parsed = parse_import(&content, snapshot.source_file.as_deref(), &[])?;
        let reparsed_preview = preview_value(&parsed.preview)?;
        if reparsed_preview != snapshot.preview {
            return Err(ImportSessionError::new(
                ImportSessionErrorCode::SnapshotMismatch,
                "import session snapshot does not match its secret",
            )
            .for_session(&session_id));
        }
        let prepared = snapshot.final_preview.is_some();
        if let Some(final_preview) = snapshot.final_preview {
            let final_preview: ImportPreview =
                serde_json::from_value(final_preview).map_err(|_| {
                    ImportSessionError::new(
                        ImportSessionErrorCode::SnapshotInvalid,
                        "prepared import preview is invalid",
                    )
                    .for_session(&session_id)
                })?;
            bind_prepared_items(&session_id, &mut parsed.items, &final_preview)?;
            parsed.preview = final_preview;
        }
        Ok(session_from_parsed(
            session_id,
            snapshot.created_at_ms,
            parsed,
            prepared,
        ))
    }

    pub fn prepare(
        &self,
        mut session: ImportSession,
        new_content: Option<&str>,
    ) -> Result<ImportSession, ImportSessionError> {
        let session_id = &session.session_id;
        let mut snapshot = read_snapshot(&self.root, session_id, false)?;
        if session.prepared || session.created_at_ms != snapshot.created_at_ms {
            return Err(ImportSessionError::new(
                ImportSessionErrorCode::SnapshotMismatch,
                "import session changed during preparation",
            )
            .for_session(session_id));
        }
        let path = prepared_snapshot_path(&self.root, session_id)?;
        if path.exists() {
            return Err(ImportSessionError::new(
                ImportSessionErrorCode::SessionCollision,
                "prepared import session already exists",
            )
            .for_session(session_id));
        }
        if let Some(content) = new_content {
            let (mut parsed, source_file) =
                parse_import_for_snapshot(content, snapshot.source_file.as_deref())?;
            bind_prepared_items(session_id, &mut parsed.items, &session.preview)?;
            session.items = parsed.items;
            snapshot.source_file = source_file;
            snapshot.secret_ref = prepared_secret_ref(session_id);
            snapshot.preview = preview_value(&parsed.preview)?;
        } else if !session.matches_selectable_items() {
            return Err(ImportSessionError::new(
                ImportSessionErrorCode::SnapshotMismatch,
                "prepared import preview does not match its secret",
            )
            .for_session(session_id));
        }
        snapshot.final_preview = Some(preview_value(&session.preview)?);
        validate_snapshot(&snapshot, session_id, true)?;
        self.persist_snapshot(&path, &snapshot, new_content)?;
        session.prepared = true;
        Ok(session)
    }

    pub fn cancel(&self, session_id: &str) -> Result<(), ImportSessionError> {
        self.clear(session_id)
    }

    pub fn complete(&self, session_id: &str) -> Result<(), ImportSessionError> {
        self.clear(session_id)
    }

    pub fn cleanup_expired(&self) -> Result<usize, ImportSessionError> {
        self.cleanup_expired_at(now_ms())
    }

    pub(in crate::local_pool::accounts::import_session) fn cleanup_expired_at(
        &self,
        now_ms: u64,
    ) -> Result<usize, ImportSessionError> {
        let directory = self.root.join("imports");
        let directory_entries = match fs::read_dir(&directory) {
            Ok(directory_entries) => directory_entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(_) => {
                return Err(ImportSessionError::new(
                    ImportSessionErrorCode::SnapshotIo,
                    "failed to inspect import session directory",
                ));
            }
        };
        let mut stale = Vec::new();
        for directory_entry in directory_entries {
            let directory_entry = directory_entry.map_err(|_| {
                ImportSessionError::new(
                    ImportSessionErrorCode::SnapshotIo,
                    "failed to inspect import session directory",
                )
            })?;
            let file_type = directory_entry.file_type().map_err(|_| {
                ImportSessionError::new(
                    ImportSessionErrorCode::SnapshotIo,
                    "failed to inspect import session snapshot",
                )
            })?;
            if !file_type.is_file() || file_type.is_symlink() {
                continue;
            }
            let Some(name) = directory_entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Some(session_id) = name.strip_suffix(".json") else {
                continue;
            };
            if session_id.ends_with(".prepared") || validate_session_id(session_id).is_err() {
                continue;
            }
            let Ok(snapshot) = read_snapshot(&self.root, session_id, false) else {
                continue;
            };
            if snapshot.created_at_ms.saturating_add(IMPORT_SESSION_TTL_MS) <= now_ms {
                stale.push(session_id.to_string());
            }
        }
        for session_id in &stale {
            self.clear(session_id)?;
        }
        Ok(stale.len())
    }

    pub(in crate::local_pool::accounts::import_session) fn start_with_id(
        &self,
        session_id: &str,
        content: &str,
        source_file: Option<&str>,
    ) -> Result<ImportSession, ImportSessionError> {
        let session_id = validate_session_id(session_id)?;
        let (parsed, stable_source_file) = parse_import_for_snapshot(content, source_file)?;
        self.start_parsed(session_id, content, parsed, stable_source_file)
    }

    fn start_parsed(
        &self,
        session_id: String,
        content: &str,
        parsed: ParsedImport,
        source_file: Option<String>,
    ) -> Result<ImportSession, ImportSessionError> {
        let preview = preview_value(&parsed.preview)?;
        validate_preview(&preview)?;
        let created_at_ms = now_ms();
        let secret_ref = secret_ref(&session_id);
        let snapshot = SessionSnapshot {
            version: SNAPSHOT_VERSION,
            session_id: session_id.clone(),
            created_at_ms,
            source_file,
            secret_ref: secret_ref.clone(),
            preview,
            final_preview: None,
        };
        let path = snapshot_path(&self.root, &session_id)?;
        if path.exists() {
            return Err(ImportSessionError::new(
                ImportSessionErrorCode::SessionCollision,
                "import session already exists",
            )
            .for_session(&session_id));
        }
        if self
            .secrets
            .load(&secret_ref)
            .map_err(|_| {
                ImportSessionError::new(
                    ImportSessionErrorCode::SecretStoreUnavailable,
                    "import session secret store is unavailable",
                )
                .for_session(&session_id)
            })?
            .is_some()
        {
            return Err(ImportSessionError::new(
                ImportSessionErrorCode::SessionCollision,
                "import session already exists",
            )
            .for_session(&session_id));
        }
        self.persist_snapshot(&path, &snapshot, Some(content))?;

        Ok(session_from_parsed(
            session_id,
            created_at_ms,
            parsed,
            false,
        ))
    }

    fn persist_snapshot(
        &self,
        path: &Path,
        snapshot: &SessionSnapshot,
        new_content: Option<&str>,
    ) -> Result<(), ImportSessionError> {
        let session_id = &snapshot.session_id;
        if let Some(content) = new_content {
            self.secrets
                .save(&snapshot.secret_ref, content)
                .map_err(|_| {
                    ImportSessionError::new(
                        ImportSessionErrorCode::SecretStoreUnavailable,
                        "failed to save import session secret",
                    )
                    .for_session(session_id)
                })?;
        }
        write_snapshot_new(path, snapshot).map_err(|error| {
            if new_content.is_some() && self.secrets.delete(&snapshot.secret_ref).is_err() {
                ImportSessionError::new(
                    ImportSessionErrorCode::RecoveryRequired,
                    "failed to roll back import session secret",
                )
                .for_session(session_id)
            } else {
                error.for_session(session_id)
            }
        })
    }

    fn load_secret(
        &self,
        secret_ref: &str,
        session_id: &str,
    ) -> Result<String, ImportSessionError> {
        self.secrets
            .load(secret_ref)
            .map_err(|_| {
                ImportSessionError::new(
                    ImportSessionErrorCode::SecretStoreUnavailable,
                    "import session secret is unavailable",
                )
                .for_session(session_id)
            })?
            .ok_or_else(|| {
                ImportSessionError::new(
                    ImportSessionErrorCode::SecretMissing,
                    "import session secret is missing",
                )
                .for_session(session_id)
            })
    }

    fn clear(&self, session_id: &str) -> Result<(), ImportSessionError> {
        let session_id = validate_session_id(session_id)?;
        self.clear_prepared(&session_id)?;
        let path = snapshot_path(&self.root, &session_id)?;
        self.clear_snapshot(&session_id, &secret_ref(&session_id), &path)
    }

    fn clear_prepared(&self, session_id: &str) -> Result<(), ImportSessionError> {
        let path = prepared_snapshot_path(&self.root, session_id)?;
        self.clear_snapshot(session_id, &prepared_secret_ref(session_id), &path)
    }

    fn clear_snapshot(
        &self,
        session_id: &str,
        owned_secret_ref: &str,
        path: &Path,
    ) -> Result<(), ImportSessionError> {
        self.secrets.delete(owned_secret_ref).map_err(|_| {
            ImportSessionError::new(
                ImportSessionErrorCode::SecretStoreUnavailable,
                "failed to delete import session secret",
            )
            .for_session(session_id)
        })?;
        let temp = snapshot_temp_path(path);
        for file in [path, &temp] {
            remove_snapshot_file(file).map_err(|_| {
                ImportSessionError::new(
                    ImportSessionErrorCode::CleanupIncomplete,
                    "import session secret was cleared but snapshot cleanup is incomplete",
                )
                .for_session(session_id)
            })?;
        }
        Ok(())
    }
}
