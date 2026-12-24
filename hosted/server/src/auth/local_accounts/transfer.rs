use super::{
    App, authorize, busy, http, invalid, matches_session, not_found, now_ms, storage_error,
    store::{Account, MAX_ACCOUNTS, fixed_client_identity},
};
use axum::{
    extract::{FromRequest, Multipart, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
use uuid::Uuid;
use zenith_relay_core::{
    accounts::{
        AccountExportCredential, AccountExportFormat, ImportAuthMode, ImportFormat,
        ImportIssueCode, MAX_ACCOUNT_EXPORT_ITEMS, MAX_IMPORT_BYTES, MAX_IMPORT_ITEMS,
        ParsedImportItem, build_account_export, normalize_selected_item_ids,
        parse_import_candidates,
    },
    providers::chatgpt::OAuthClientKind,
};
use zenith_relay_vault_envelope::account_bundle::{self, SecretString};
use zeroize::Zeroizing;

pub(super) const MAX_UPLOAD: usize = account_bundle::max_file_bytes(MAX_IMPORT_BYTES) + 128 * 1024;
const AGE_MAGIC: &[u8] = b"age-encryption.org/v1\n";
const REVIEW_TTL: Duration = Duration::from_secs(300);

pub(super) struct Review {
    binding: super::super::desktop_auth::Binding,
    id: Uuid,
    owner: hmac::Tag,
    until: Instant,
    removal_epoch: u64,
    items: HashMap<String, Account>,
}

struct Input {
    documents: Vec<Zeroizing<Vec<u8>>>,
    password: Option<Zeroizing<String>>,
}

#[derive(Serialize)]
struct Row {
    item_id: String,
    label: String,
    method: Option<OAuthClientKind>,
    state: &'static str,
}

enum ImportError {
    Password,
    Invalid,
}

impl ImportError {
    fn response(self) -> Response {
        match self {
            Self::Password => http::error(
                StatusCode::BAD_REQUEST,
                "local_import_password",
                "Enter the password for the protected account file.",
            ),
            Self::Invalid => http::error(
                StatusCode::BAD_REQUEST,
                "local_import_invalid",
                "Cannot read the account file.",
            ),
        }
    }
}

fn reference(
    item: &ParsedImportItem,
    method: OAuthClientKind,
    label: &str,
    imported_proxy_endpoint: Option<String>,
) -> Option<Account> {
    if !matches!(
        item.source_format(),
        ImportFormat::ZenithV1 | ImportFormat::ZenithV2
    ) {
        return None;
    }
    let mut registration = item.secrets().siwc_registration().cloned();
    let identity = match (method, registration.as_mut()) {
        (OAuthClientKind::Siwc, Some(registration)) => {
            registration.requires_reauthentication = true;
            registration.scopes.clear();
            registration.earliest_refresh_at_ms = None;
            registration.identity_key()
        }
        (OAuthClientKind::Siwc, None) | (_, Some(_)) => return None,
        (_, None) => {
            // Import only a stable account/user pair; a displayed label or email
            // is not enough to bind the next authorization to this connection.
            let user = item.chatgpt_user_id.as_deref()?;
            fixed_client_identity(method, item.account_id.as_deref(), Some(user), None)?
        }
    };
    Some(Account {
        id: Uuid::new_v4(),
        identity,
        label: label.to_owned(),
        method,
        plan: None,
        registration,
        credential: None,
        note: String::new(),
        imported_proxy_endpoint,
        login_notes: item.file_login_notes().into(),
        created_ms: now_ms(),
        authorized_ms: None,
        trash: None,
        operating: Default::default(),
    })
}

async fn input(s: &App, req: Request) -> Result<Input, ImportError> {
    let mut form = Multipart::from_request(req, s)
        .await
        .map_err(|_| ImportError::Invalid)?;
    let mut input = Input {
        documents: Vec::new(),
        password: None,
    };
    let mut bytes = 0_usize;
    while let Some(field) = form.next_field().await.map_err(|_| ImportError::Invalid)? {
        match field.name() {
            Some("document") if input.documents.len() < MAX_IMPORT_ITEMS => {
                let raw = field.bytes().await.map_err(|_| ImportError::Invalid)?;
                bytes = bytes.saturating_add(raw.len());
                if bytes > account_bundle::max_file_bytes(MAX_IMPORT_BYTES) {
                    return Err(ImportError::Invalid);
                }
                input.documents.push(Zeroizing::new(raw.to_vec()));
            }
            Some("password") if input.password.is_none() => {
                let value = field.text().await.map_err(|_| ImportError::Invalid)?;
                let value = Zeroizing::new(value);
                if value.len() > 1024 {
                    return Err(ImportError::Password);
                }
                input.password = Some(value);
            }
            _ => return Err(ImportError::Invalid),
        }
    }
    if input.documents.is_empty() {
        return Err(ImportError::Invalid);
    }
    Ok(input)
}

fn prepare(
    input: Input,
    mut seen: HashSet<String>,
) -> Result<(Vec<Row>, HashMap<String, Account>), ImportError> {
    let mut documents = Zeroizing::new(Vec::<String>::new());
    for doc in input.documents {
        let plain = if doc.starts_with(AGE_MAGIC) {
            let password = input
                .password
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or(ImportError::Password)?;
            account_bundle::decrypt(
                &doc,
                SecretString::from(password.as_str()),
                MAX_IMPORT_BYTES,
            )
            .map_err(|_| ImportError::Password)?
        } else {
            doc
        };
        let text = std::str::from_utf8(&plain).map_err(|_| ImportError::Invalid)?;
        documents.push(text.trim_start_matches('\u{feff}').to_owned());
    }
    let parsed = parse_import_candidates(&documents).map_err(|_| ImportError::Invalid)?;
    let mut items: HashMap<_, _> = parsed
        .items
        .iter()
        .map(|item| (item.item_id.as_str(), item))
        .collect();
    let mut staged = HashMap::new();
    let mut rows = Vec::new();
    for row in parsed.preview.rows {
        let source = items.remove(row.item_id.as_str());
        let eligible = row.selectable
            && matches!(
                row.auth_mode,
                ImportAuthMode::OAuth | ImportAuthMode::ImportedToken
            );
        let method = row.oauth_client_kind;
        let label = super::sign_in::label(&row.label);
        let mut state = match row.error.as_ref().map(|issue| issue.code) {
            Some(ImportIssueCode::DuplicateItem) => "duplicate",
            Some(_) => "invalid",
            None => "unsupported",
        };
        if eligible
            && let Some((source, method)) = source.zip(method)
            && let Some(account) = reference(source, method, &label, row.bundle_proxy_endpoint)
        {
            if seen.insert(account.identity.clone()) {
                state = "sign_in_required";
                staged.insert(row.item_id.clone(), account);
            } else {
                state = "duplicate";
            }
        }
        rows.push(Row {
            item_id: row.item_id,
            label,
            method,
            state,
        });
    }
    Ok((rows, staged))
}

pub(super) async fn review(
    State(s): State<App>,
    axum::Extension(binding): axum::Extension<super::super::desktop_auth::Binding>,
    req: Request,
) -> http::ResponseResult {
    let (workspace, owner) = authorize(&s, req.headers(), true).await?;
    let input = input(&s, req).await.map_err(|e| e.response())?;
    let (existing, removal_epoch) = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        let identities = store.accounts.iter().map(|a| a.identity.clone()).collect();
        (identities, store.removal_epoch)
    };
    let (rows, items) = tokio::task::spawn_blocking(move || prepare(input, existing))
        .await
        .map_err(|_| storage_error())?
        .map_err(|e| e.response())?;
    let _lease = binding.lock(&s, &owner).await?;
    let mut work = workspace.work.lock().map_err(|_| storage_error())?;
    let now = Instant::now();
    work.reviews
        .retain(|review| review.until > now && !matches_session(&review.owner, &owner));
    if work.reviews.len() >= 4 {
        return Err(busy().into());
    }
    let id = Uuid::new_v4();
    work.reviews.push(Review {
        binding,
        id,
        owner,
        until: now + REVIEW_TTL,
        removal_epoch,
        items,
    });
    Ok(http::success(serde_json::json!({ "id": id, "rows": rows })))
}

fn review_index(reviews: &[Review], owner: &hmac::Tag, id: Uuid) -> Option<usize> {
    reviews.iter().position(|review| {
        review.id == id && matches_session(&review.owner, owner) && review.until > Instant::now()
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Apply {
    item_ids: Vec<String>,
}

pub(super) async fn apply(
    State(s): State<App>,
    axum::Extension(binding): axum::Extension<super::super::desktop_auth::Binding>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
    http::JsonInput(input): http::JsonInput<Apply>,
) -> http::ResponseResult {
    let (workspace, owner) = authorize(&s, &headers, true).await?;
    let ids = normalize_selected_item_ids(input.item_ids).map_err(|_| invalid())?;
    let _lease = binding.lock(&s, &owner).await?;
    let mut work = workspace.work.lock().map_err(|_| storage_error())?;
    let index = review_index(&work.reviews, &owner, id).ok_or_else(not_found)?;
    let review = &work.reviews[index];
    if binding != review.binding {
        return Err(super::super::desktop_auth::required().into());
    }
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    if review.removal_epoch != store.removal_epoch {
        work.reviews.swap_remove(index);
        return Err(not_found().into());
    }
    let mut seen: HashSet<_> = store
        .accounts
        .iter()
        .map(|row| row.identity.clone())
        .collect();
    let mut next = store.accounts.clone();
    let prior = next.len();
    for item in ids {
        let account = review.items.get(&item).ok_or_else(invalid)?;
        if seen.insert(account.identity.clone()) {
            next.push(account.clone());
        }
    }
    if next.len() > MAX_ACCOUNTS {
        return Err(busy().into());
    }
    let count = next.len() - prior;
    if count != 0 {
        store.save(&next).map_err(|_| storage_error())?;
        store.accounts = next;
    }
    work.reviews.swap_remove(index);
    Ok(http::success(serde_json::json!({ "imported": count })))
}

pub(super) async fn cancel(
    State(s): State<App>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
) -> http::ResponseResult {
    let (workspace, owner) = authorize(&s, &headers, true).await?;
    let mut work = workspace.work.lock().map_err(|_| storage_error())?;
    if let Some(index) = review_index(&work.reviews, &owner, id) {
        work.reviews.swap_remove(index);
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Export {
    ids: Vec<Uuid>,
    password: String,
    description: Option<String>,
    #[serde(default)]
    include_notes: bool,
}

pub(super) async fn export(
    State(s): State<App>,
    axum::Extension(binding): axum::Extension<super::super::desktop_auth::Binding>,
    headers: HeaderMap,
    http::JsonInput(input): http::JsonInput<Export>,
) -> http::ResponseResult {
    let (workspace, owner) = authorize(&s, &headers, true).await?;
    let mut seen = HashSet::new();
    if input.ids.is_empty()
        || input.ids.len() > MAX_ACCOUNT_EXPORT_ITEMS
        || input.ids.iter().any(|id| !seen.insert(id))
    {
        return Err(invalid().into());
    }
    let password = account_bundle::export_password(input.password).map_err(|_| invalid())?;
    let (accounts, removal_epoch) = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        let accounts = input
            .ids
            .into_iter()
            .map(|id| {
                store
                    .export_account(id, input.include_notes)
                    .ok_or_else(|| not_found().into())
            })
            .collect::<http::ResponseResult<Vec<_>>>()?;
        (accounts, store.removal_epoch)
    };
    let bytes = tokio::task::spawn_blocking(move || {
        protected_export(&accounts, password, input.description.as_deref())
    })
    .await
    .map_err(|_| storage_error())??;
    let _lease = binding.lock(&s, &owner).await?;
    if workspace
        .store
        .lock()
        .map_err(|_| storage_error())?
        .removal_epoch
        != removal_epoch
    {
        return Err(not_found().into());
    }
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"zenith.json.age\"",
            ),
        ],
        bytes,
    )
        .into_response())
}

fn protected_export(
    accounts: &[AccountExportCredential],
    password: SecretString,
    description: Option<&str>,
) -> http::ResponseResult<Vec<u8>> {
    let document =
        build_account_export(AccountExportFormat::Zenith, accounts, now_ms(), description)
            .map_err(|_| invalid())?;
    let text = Zeroizing::new(document.content);
    account_bundle::encrypt(text.as_bytes(), password).map_err(|_| busy().into())
}

#[cfg(test)]
mod tests {
    use super::super::store::{Credential, Store};
    use super::*;
    use serde_json::json;
    use zenith_relay_core::accounts::AccountRouteGroup;

    const INPUT: &str = r#"{
      "format":"zenith","version":1,"accounts":[{
        "provider":"openai","name":"Test account","oauth_client_kind":"siwc",
        "auth":{"type":"oauth","accessToken":"synthetic-only-access","refreshToken":"synthetic-only-refresh"},
        "siwc":{"issuer":"https://auth.openai.com","subject":"fixture-sub","clientId":"oaiapp_fixture","hostId":"old-host","scopes":["resource.invoke","chatgpt.tokens.use.direct"]}
      }]
    }"#;

    fn input() -> Input {
        Input {
            documents: vec![Zeroizing::new(INPUT.as_bytes().to_vec())],
            password: None,
        }
    }

    #[test]
    fn import_uses_desktop_format_but_cannot_activate_a_copied_grant() {
        let (rows, items) = prepare(input(), HashSet::new()).ok().unwrap();
        assert_eq!(rows[0].state, "sign_in_required");
        let account = items.get(&rows[0].item_id).unwrap();
        assert!(account.credential.is_none());
        assert!(!account.can_export(now_ms()));
        let registration = account.registration.as_ref().unwrap();
        assert!(!registration.plan_use_enabled());
        assert!(registration.requires_reauthentication);
        let seen = HashSet::from([account.identity.clone()]);
        let (rows, items) = prepare(input(), seen).ok().unwrap();
        assert!(items.is_empty());
        assert_eq!(rows[0].state, "duplicate");
    }

    #[test]
    fn batch_review_keeps_upload_order_and_rejects_only_the_bad_rows() {
        let mut batch = input();
        batch.documents.extend([
            Zeroizing::new(b"{malformed".to_vec()),
            Zeroizing::new(
                INPUT
                    .replace("fixture-sub", "second-fixture-sub")
                    .into_bytes(),
            ),
            Zeroizing::new(INPUT.as_bytes().to_vec()),
        ]);
        let (rows, items) = prepare(batch, HashSet::new()).ok().unwrap();
        assert_eq!(
            rows.iter().map(|row| row.state).collect::<Vec<_>>(),
            [
                "sign_in_required",
                "invalid",
                "sign_in_required",
                "duplicate"
            ]
        );
        assert_eq!(items.len(), 2);
        assert!(items.values().all(|item| item.credential.is_none()));
    }

    #[test]
    fn native_bundle_preserves_distinct_methods_without_activating_credentials() {
        let fixed = |method: &str, label: &str, user: Option<&str>| {
            serde_json::json!({
                "provider": "openai", "name": label, "oauth_client_kind": method, "proxyIndex": 0,
                "auth": {"type": "oauth", "accessToken": "synthetic-fixed-access"},
                "identity": {"accountId": "fixture-workspace", "userId": user},
                "password": "synthetic-note-password",
                "2fa": "GEZDGNBVGY3TQOJQ",
            })
        };
        let document = serde_json::json!({
            "format": "zenith", "version": 2,
            "proxies": ["http://fixture-proxy:synthetic-proxy-password@proxy.example.test:8888"],
            "accounts": [
                fixed("excel_bps", "Excel fixture", Some("fixture-user")),
                fixed("codex", "Codex fixture", Some("fixture-user")),
                fixed("excel_bps", "Incomplete fixture", None)
            ],
        });
        let (rows, items) = prepare(
            Input {
                documents: vec![Zeroizing::new(serde_json::to_vec(&document).unwrap())],
                password: None,
            },
            HashSet::new(),
        )
        .ok()
        .unwrap();
        assert_eq!(rows[2].state, "unsupported");
        assert_eq!(items.len(), 2);
        for (row, method) in rows
            .iter()
            .zip([OAuthClientKind::ExcelBps, OAuthClientKind::Codex])
        {
            let account = &items[&row.item_id];
            assert_eq!(account.method, method);
            assert_eq!(account.state(now_ms()), "sign_in_required");
            assert!(account.registration.is_none() && account.credential.is_none());
            assert_eq!(
                account.imported_proxy_endpoint.as_deref(),
                Some("http://proxy.example.test:8888")
            );
            let stored = serde_json::to_string(&account).unwrap();
            for secret in [
                "synthetic-fixed-access",
                "synthetic-proxy-password",
                "fixture-proxy",
            ] {
                assert!(!stored.contains(secret));
            }
            assert_eq!(
                serde_json::to_value(&account.login_notes).unwrap(),
                json!({"email": "", "phone": "", "password": "synthetic-note-password", "totpSecret": "GEZDGNBVGY3TQOJQ"}),
            );
        }
        let standalone = serde_json::json!({
            "name": "Standalone", "oauth_client_kind": "excel_bps",
            "access_token": "synthetic-fixed-access",
            "account_id": "fixture-workspace", "user_id": "fixture-user",
        });
        let (rows, items) = prepare(
            Input {
                documents: vec![Zeroizing::new(serde_json::to_vec(&standalone).unwrap())],
                password: None,
            },
            HashSet::new(),
        )
        .ok()
        .unwrap();
        assert_eq!(rows[0].state, "unsupported");
        assert!(items.is_empty());

        // An unsupported row with the same account/user IDs cannot claim the
        // identity before the native export is reviewed.
        let mixed = serde_json::json!([standalone, document]);
        let (rows, items) = prepare(
            Input {
                documents: vec![Zeroizing::new(serde_json::to_vec(&mixed).unwrap())],
                password: None,
            },
            HashSet::new(),
        )
        .ok()
        .unwrap();
        assert_eq!(
            rows.iter().map(|row| row.state).collect::<Vec<_>>(),
            [
                "unsupported",
                "sign_in_required",
                "sign_in_required",
                "unsupported"
            ]
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[&rows[1].item_id].label, "Excel fixture");
    }

    #[test]
    fn protected_export_round_trips_and_private_inventory_survives_reopen() {
        const ORIGIN: &str = "https://localhost:14742";
        const PASSWORD: &str = "fixture-file-password";
        let notes = json!({
            "email": "private-note@example.test", "phone": "+12025550156",
            "password": "synthetic-shared-password", "totpSecret": "GEZDGNBVGY3TQOJQ",
        });
        let root = tempfile::tempdir().unwrap();
        let web = root.path().join("web");
        let private = root.path().join("private");
        std::fs::create_dir(&web).unwrap();
        std::fs::create_dir(&private).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(Store::open(ORIGIN, &web, &web).is_err());
        let store = Store::open(ORIGIN, &private, &web).unwrap();
        assert!(Store::open(ORIGIN, &private, &web).is_err());
        let host_id = store.host_id.clone();
        let (_, staged) = prepare(input(), HashSet::new()).ok().unwrap();
        let mut account = staged.into_values().next().unwrap();
        let registration = account.registration.as_mut().unwrap();
        registration.host_id.clone_from(&host_id);
        registration.requires_reauthentication = false;
        registration.scopes = vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()];
        let now = now_ms();
        registration.earliest_refresh_at_ms = Some(now + 120_000);
        account.credential = Some(Credential {
            access: "synthetic-only-access".into(),
            refresh: Some("synthetic-only-refresh".into()),
            id: Some("synthetic-only-id".into()),
            expires_ms: Some(now + 600_000),
        });
        account.authorized_ms = Some(now);
        account.note = "Fixture note".into();
        let mut notes_owner = account.clone();
        notes_owner.id = Uuid::new_v4();
        notes_owner.identity = "fixture-other-method".into();
        notes_owner.method = OAuthClientKind::Codex;
        notes_owner.credential = None;
        notes_owner.registration = None;
        notes_owner.authorized_ms = None;
        let bookmark = "https://mail.example.test/owner-private-bookmark";
        let mut private_notes = notes.clone();
        private_notes["emailLink"] = json!(bookmark);
        notes_owner.login_notes = serde_json::from_value(private_notes).unwrap();
        let route = AccountRouteGroup {
            account_ids: vec![account.id.to_string(), notes_owner.id.to_string()],
            selected_account_id: account.id.to_string(),
            notes_account_id: Some(notes_owner.id.to_string()),
        };
        store
            .save_with_routes(&[account.clone(), notes_owner], &[route])
            .unwrap();
        drop(store);

        assert!(Store::open("https://localhost:14743", &private, &web).is_err());
        let store = Store::open(ORIGIN, &private, &web).unwrap();
        assert_eq!(store.host_id, host_id);
        let saved = &store.accounts[0];
        assert_eq!(saved.id, account.id);
        assert_eq!(saved.note, "Fixture note");
        assert_eq!(
            store.accounts[1].login_notes.as_notes().email_link,
            Some(bookmark)
        );
        let frame = std::fs::read(private.join("accounts.zhv")).unwrap();
        assert!(
            !frame
                .windows(bookmark.len())
                .any(|w| w == bookmark.as_bytes())
        );
        for include_notes in [false, true] {
            let bytes = protected_export(
                &[store.export_account(saved.id, include_notes).unwrap()],
                SecretString::from(PASSWORD),
                None,
            )
            .unwrap();
            assert!(bytes.starts_with(AGE_MAGIC));
            let plain =
                account_bundle::decrypt(&bytes, SecretString::from(PASSWORD), MAX_IMPORT_BYTES)
                    .unwrap();
            assert!(
                !std::str::from_utf8(&plain)
                    .unwrap()
                    .contains("owner-private-bookmark")
            );
            let parsed = zenith_relay_core::accounts::parse_import(
                std::str::from_utf8(&plain).unwrap(),
                None,
                &[],
            )
            .unwrap();
            let item = &parsed.items[0];
            let secrets = item.secrets();
            assert_eq!(secrets.access_token(), Some("synthetic-only-access"));
            assert_eq!(secrets.refresh_token(), Some("synthetic-only-refresh"));
            assert_eq!(secrets.id_token(), Some("synthetic-only-id"));
            assert_eq!(secrets.siwc_issued_at_ms(), Some(now));
            assert_eq!(item.expires_at_ms, Some(now + 600_000));
            assert_eq!(
                secrets.siwc_registration().unwrap().earliest_refresh_at_ms,
                Some(now + 120_000)
            );
            assert_eq!(saved.state(now), "connected");
            let protected = |password: &str| Input {
                documents: vec![Zeroizing::new(bytes.clone())],
                password: Some(Zeroizing::new(password.to_owned())),
            };
            if !include_notes {
                assert!(matches!(
                    prepare(protected("wrong"), HashSet::new()),
                    Err(ImportError::Password)
                ));
            }
            let (rows, staged) = prepare(protected(PASSWORD), HashSet::new()).ok().unwrap();
            assert_eq!(rows[0].label, saved.label);
            let imported = &staged[&rows[0].item_id];
            assert_eq!(imported.identity, saved.identity);
            assert!(!imported.can_export(now_ms()));
            assert_eq!(imported.login_notes.is_empty(), !include_notes);
            if include_notes {
                assert_eq!(serde_json::to_value(&imported.login_notes).unwrap(), notes);
            }
            let preview = serde_json::to_string(&rows).unwrap();
            assert!(!preview.contains(bookmark));
            for value in notes
                .as_object()
                .unwrap()
                .values()
                .filter_map(|value| value.as_str())
            {
                assert!(!preview.contains(value));
                assert!(
                    !frame
                        .windows(value.len())
                        .any(|window| window == value.as_bytes())
                );
            }
        }
    }
}
