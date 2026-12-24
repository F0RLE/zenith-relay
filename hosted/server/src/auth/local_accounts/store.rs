pub mod recovery;

use atomicwrites::{AllowOverwrite, DisallowOverwrite};
use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use uuid::Uuid;
#[cfg(feature = "local-account-workspace")]
use zenith_relay_core::accounts::AccountExportCredential;
use zenith_relay_core::{
    PoolRoutingPolicy,
    accounts::{
        AccountAuthState, AccountHealthState, AccountLoginNotes, AccountRouteGroup,
        AccountRouteScope, chatgpt_token_identity_key, normalize_login_email,
        normalize_login_email_link, normalize_login_password, normalize_login_phone,
        normalize_login_totp_secret, validate_account_route_groups,
    },
    providers::access::AuthSwitches,
    providers::chatgpt::{
        OAuthClientKind, SiwcRegistration,
        connector::{credentials::StoredCodexCredentials, import::imported_identity},
    },
    providers::connectors::{AccountAction, AccountConnector, AccountHost},
    quota::{QuotaSnapshot, Subscription, reported_subscription_plan},
};
use zenith_relay_vault_envelope::{Envelope, OVERHEAD};
use zeroize::{Zeroize, Zeroizing};

pub(super) const MAX_ACCOUNTS: usize = 1_024;
const LIMIT: usize = 32 * 1024 * 1024;
const ERROR: &str = "local account workspace requires a private directory outside the website";

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Credential {
    pub access: String,
    pub refresh: Option<String>,
    pub id: Option<String>,
    pub expires_ms: Option<u64>,
}

impl Drop for Credential {
    fn drop(&mut self) {
        self.access.zeroize();
        self.refresh.zeroize();
        self.id.zeroize();
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(transparent)]
pub(super) struct Secret(pub String);

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Operating {
    pub enabled: bool,
    pub in_pool: bool,
    // Binding identifies one grant to the runtime. Revision also fences route edits.
    pub binding: Uuid,
    pub revision: Uuid,
    pub proxy: Option<Secret>,
    pub proxy_id: Option<Uuid>,
    pub models: Option<Vec<String>>,
    pub quota: QuotaSnapshot,
    #[serde(skip_serializing_if = "zenith_relay_core::quota::AccountQuotaLimits::is_unlimited")]
    pub quota_limits: zenith_relay_core::quota::AccountQuotaLimits,
    pub allowed_models: Vec<String>,
    pub desktop_settings: Option<zenith_relay_core::accounts::handoff::DesktopSettings>,
    pub subscription: Subscription,
    pub health: AccountHealthState,
    pub last_error: Option<String>,
    pub auth: AccountAuthState,
    pub secret: Option<Secret>,
    pub rotation: Option<Secret>,
    pub member_rules: MemberRules,
}

impl Default for Operating {
    fn default() -> Self {
        Self {
            enabled: true,
            in_pool: false,
            binding: Uuid::new_v4(),
            revision: Uuid::new_v4(),
            proxy: None,
            proxy_id: None,
            models: None,
            quota: QuotaSnapshot::default(),
            quota_limits: Default::default(),
            allowed_models: Vec::new(),
            desktop_settings: None,
            subscription: Subscription::default(),
            health: AccountHealthState::Unknown,
            last_error: None,
            auth: AccountAuthState::Unknown,
            secret: None,
            rotation: None,
            member_rules: MemberRules::default(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct MemberRules {
    pub revision: Uuid,
    pub draining: bool,
    pub purchase_cost_micro_usd: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "zenith_relay_core::pricing::AccountSalePricing::is_empty"
    )]
    pub sale_pricing: zenith_relay_core::pricing::AccountSalePricing,
    pub excluded_models: BTreeSet<String>,
}

impl Default for MemberRules {
    fn default() -> Self {
        Self {
            revision: Uuid::new_v4(),
            draining: false,
            purchase_cost_micro_usd: None,
            sale_pricing: Default::default(),
            excluded_models: BTreeSet::new(),
        }
    }
}

impl Operating {
    pub(super) fn invalidate_observations(&mut self) {
        self.revision = Uuid::new_v4();
        self.models = None;
        self.quota = QuotaSnapshot::default();
        self.subscription = Subscription::default();
        self.health = AccountHealthState::Unknown;
        self.last_error = None;
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct LoginNotes {
    email: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    email_link: String,
    password: String,
    phone: String,
    totp_secret: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct LoginNotesPatch {
    email: Option<String>,
    email_link: Option<String>,
    password: Option<String>,
    phone: Option<String>,
    totp_secret: Option<String>,
}

impl LoginNotes {
    pub fn is_empty(&self) -> bool {
        self.email.is_empty()
            && self.email_link.is_empty()
            && self.password.is_empty()
            && self.phone.is_empty()
            && self.totp_secret.is_empty()
    }

    pub fn apply(&mut self, patch: &LoginNotesPatch) -> Result<(), ()> {
        if let Some(value) = patch.email_link.as_deref() {
            let link = if value.trim().is_empty() {
                String::new()
            } else {
                normalize_login_email_link(value).ok_or(())?
            };
            self.email_link.zeroize();
            self.email_link = link;
        }
        for (stored, edited, normalize) in [
            (
                &mut self.email,
                patch.email.as_deref(),
                normalize_login_email as fn(&str) -> Option<String>,
            ),
            (
                &mut self.password,
                patch.password.as_deref(),
                normalize_login_password,
            ),
            (
                &mut self.phone,
                patch.phone.as_deref(),
                normalize_login_phone,
            ),
            (
                &mut self.totp_secret,
                patch.totp_secret.as_deref(),
                normalize_login_totp_secret,
            ),
        ] {
            if let Some(value) = edited {
                stored.zeroize();
                *stored = normalize(value).unwrap_or_default();
            }
        }
        Ok(())
    }
}

impl From<AccountLoginNotes<&str>> for LoginNotes {
    fn from(notes: AccountLoginNotes<&str>) -> Self {
        Self {
            email: notes.email.unwrap_or_default().to_owned(),
            email_link: notes.email_link.unwrap_or_default().to_owned(),
            password: notes.password.unwrap_or_default().to_owned(),
            phone: notes.phone.unwrap_or_default().to_owned(),
            totp_secret: notes.totp_secret.unwrap_or_default().to_owned(),
        }
    }
}

impl LoginNotes {
    pub(super) fn as_notes(&self) -> AccountLoginNotes<&str> {
        fn nonempty(value: &str) -> Option<&str> {
            (!value.is_empty()).then_some(value)
        }
        AccountLoginNotes {
            email: nonempty(&self.email),
            email_link: nonempty(&self.email_link),
            phone: nonempty(&self.phone),
            password: nonempty(&self.password),
            totp_secret: nonempty(&self.totp_secret),
        }
    }
}

impl Drop for LoginNotesPatch {
    fn drop(&mut self) {
        self.email.zeroize();
        self.email_link.zeroize();
        self.password.zeroize();
        self.phone.zeroize();
        self.totp_secret.zeroize();
    }
}

impl Drop for LoginNotes {
    fn drop(&mut self) {
        self.email.zeroize();
        self.email_link.zeroize();
        self.password.zeroize();
        self.phone.zeroize();
        self.totp_secret.zeroize();
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Account {
    pub id: Uuid,
    pub identity: String,
    pub label: String,
    pub method: OAuthClientKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    pub registration: Option<SiwcRegistration>,
    pub credential: Option<Credential>,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_proxy_endpoint: Option<String>,
    #[serde(default)]
    pub login_notes: LoginNotes,
    pub created_ms: u64,
    pub authorized_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trash: Option<Trash>,
    #[serde(default)]
    pub operating: Operating,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(super) struct Trash {
    pub id: Uuid,
    pub at_ms: u64,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Disposition {
    Trash { revision: Uuid },
    Restore { trash_id: Uuid },
    Purge { trash_id: Uuid },
}

#[derive(Debug)]
pub(super) enum DispositionError {
    Missing,
    Changed,
    Storage,
}

pub(super) fn fixed_client_identity(
    method: OAuthClientKind,
    account_id: Option<&str>,
    user_id: Option<&str>,
    email: Option<&str>,
) -> Option<String> {
    let account_id = account_id?;
    user_id.or(email)?;
    chatgpt_token_identity_key(
        Some(account_id),
        user_id,
        email.filter(|_| user_id.is_none()),
    )
    .map(|key| method.scope_identity_key(&key))
}

impl Account {
    pub(super) fn trash_revision<'a>(&'a self, members: impl Iterator<Item = &'a Self>) -> Uuid {
        let mut linked = members.filter(|row| row.id != self.id).peekable();
        if linked.peek().is_none() {
            return self.operating.revision;
        }
        let mut digest = Context::new(&SHA256);
        digest.update(b"relay-hosted-account-trash");
        for row in std::iter::once(self).chain(linked) {
            digest.update(row.id.as_bytes());
            digest.update(row.operating.revision.as_bytes());
        }
        let mut bytes = [0_u8; 16];
        bytes.copy_from_slice(&digest.finish().as_ref()[..16]);
        uuid::Builder::from_custom_bytes(bytes).into_uuid()
    }

    pub(super) fn observed_plan(&self) -> Option<&str> {
        [
            self.operating.subscription.plan_type.as_deref(),
            self.plan.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find_map(reported_subscription_plan)
    }

    pub fn has_saved_identity(&self) -> bool {
        self.authorized_ms.is_some()
            && (self.credential.is_some() || self.operating.secret.is_some())
    }

    pub(super) fn allows_grant(
        &self,
        auth: AuthSwitches,
        grant: &StoredCodexCredentials,
        action: AccountAction,
    ) -> bool {
        let mut buffer = Uuid::encode_buffer();
        let binding = self
            .operating
            .binding
            .hyphenated()
            .encode_lower(&mut buffer);
        self.trash.is_none()
            && auth
                .authorize_account(AccountHost::Hosted, self.method, binding, grant, action)
                .is_ok()
    }

    pub fn stored_credential(&self) -> Option<StoredCodexCredentials> {
        let binding = self.operating.binding.to_string();
        if let Some(secret) = &self.operating.secret {
            let grant = StoredCodexCredentials::from_secret_json(&secret.0).ok()?;
            return self.method.owns_grant(&binding, &grant).then_some(grant);
        }
        let raw = self.credential.as_ref()?;
        if self.registration.is_some() != (self.method == OAuthClientKind::Siwc) {
            return None;
        }
        let hints = imported_identity(raw.id.as_deref(), Some(&raw.access));
        let (provider_account, user) = if let Some(registration) = &self.registration {
            if raw.access.is_empty() {
                return StoredCodexCredentials::new_siwc_identity(
                    &binding,
                    registration.clone(),
                    raw.id.clone()?,
                    hints.email,
                    self.authorized_ms?,
                    0,
                )
                .ok();
            }
            (
                registration.identity_key(),
                Some(registration.subject.clone()),
            )
        } else {
            let account = hints.account_id_hints.into_iter().find(|candidate| {
                fixed_client_identity(
                    self.method,
                    Some(candidate),
                    hints.provider_user_id.as_deref(),
                    hints.email.as_deref(),
                )
                .as_ref()
                    == Some(&self.identity)
            })?;
            (account, hints.provider_user_id)
        };
        StoredCodexCredentials::new(
            &binding,
            raw.access.clone(),
            raw.refresh.clone(),
            raw.id.clone(),
            raw.expires_ms,
            self.authorized_ms?,
            0,
            hints.email,
            Some(provider_account),
            user,
            None,
            self.plan.clone(),
            hints.account_is_fedramp,
        )
        .ok()?
        .with_oauth_client_kind(self.method)
        .with_siwc_registration(self.registration.clone())
        .ok()
    }

    pub fn proxy(&self) -> Result<Option<zenith_relay_core::ProxyConfig>, &'static str> {
        self.operating
            .proxy
            .as_ref()
            .map(|value| zenith_relay_core::ProxyConfig::parse(&value.0))
            .transpose()
    }

    pub fn proxy_endpoint(&self) -> Option<String> {
        let url =
            zenith_relay_core::proxy::parse_proxy_url(&self.operating.proxy.as_ref()?.0).ok()?;
        zenith_relay_core::proxy::proxy_endpoint(&url)
    }

    pub fn expires_at_ms(&self) -> Option<u64> {
        if self.operating.secret.is_some() {
            self.stored_credential()?.expires_at_ms()
        } else {
            self.credential.as_ref()?.expires_ms
        }
    }

    pub(super) fn needs_sign_in(&self, now: u64) -> bool {
        if self.operating.auth.requires_fresh_login() {
            return true;
        }
        if self.operating.secret.is_some() {
            // A rejected binding is not a credential with an unlimited lifetime.
            return self.stored_credential().is_none_or(|grant| {
                grant.expires_at_ms().is_some_and(|end| end <= now)
                    && grant.refresh_token().is_none()
            });
        }
        self.registration.is_some() != (self.method == OAuthClientKind::Siwc)
            || self.credential.as_ref().is_none_or(|raw| {
                raw.expires_ms.is_some_and(|end| end <= now)
                    && self
                        .stored_credential()
                        .is_none_or(|grant| grant.refresh_token().is_none())
            })
    }

    pub fn state(&self, now: u64) -> &'static str {
        if self.needs_sign_in(now) {
            "sign_in_required"
        } else if self.method != OAuthClientKind::Siwc
            || self
                .registration
                .as_ref()
                .is_some_and(SiwcRegistration::plan_use_enabled)
        {
            "connected"
        } else {
            "identity_only"
        }
    }

    pub fn can_export(&self, now: u64) -> bool {
        self.method == OAuthClientKind::Siwc
            && self.trash.is_none()
            && self.authorized_ms.is_some()
            && self.state(now) == "connected"
            && self.operating.rotation.is_none()
            && self
                .stored_credential()
                .is_some_and(|credential| credential.has_oauth())
    }

    #[cfg(feature = "local-account-workspace")]
    fn export(&self, notes: Option<&LoginNotes>) -> Option<AccountExportCredential> {
        if !self.can_export(super::now_ms()) {
            return None;
        }
        let credential = self.stored_credential()?;
        let optional = |field: &String| (!field.is_empty()).then(|| field.clone());
        Some(AccountExportCredential {
            transfer_proxy_url: None,
            transfer_proxy_hint: None,
            oauth_client_kind: self.method,
            basis_points_headers: None,
            label: self.label.clone(),
            email: notes.and_then(|notes| optional(&notes.email)),
            phone: notes.and_then(|notes| optional(&notes.phone)),
            password: notes.and_then(|notes| optional(&notes.password)),
            totp_secret: notes.and_then(|notes| optional(&notes.totp_secret)),
            access_token: credential.access_token().to_owned(),
            refresh_token: credential.refresh_token().map(str::to_owned),
            id_token: credential.id_token().map(str::to_owned),
            account_id: credential.provider_account_id().map(str::to_owned),
            user_id: credential.provider_user_id().map(str::to_owned),
            organization_id: None,
            plan_type: None,
            expires_at_ms: credential.expires_at_ms(),
            issued_at_ms: credential.issued_at_ms(),
            subscription_active_until_ms: None,
            created_at_ms: self.created_ms,
            priority: 0,
            enabled: false,
            tags: Default::default(),
            siwc_registration: credential.siwc_registration().cloned(),
        })
    }
}

// Stored locally, never accepted as a bulk write. Old inventories may also
// contain discountBps. It is deliberately ignored, not copied to every group.
#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(super) struct SaleDiscounts {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, u16>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, u16>,
}

impl SaleDiscounts {
    fn is_empty(&self) -> bool {
        self.groups.is_empty() && self.models.is_empty()
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct ModelOrder {
    pub revision: Uuid,
    pub models: Vec<String>,
    #[serde(default)]
    pub enabled_models: Option<BTreeSet<String>>,
    #[serde(default, skip_serializing)]
    pub excluded_models: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "SaleDiscounts::is_empty")]
    pub sale_discounts: SaleDiscounts,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub image_prices: BTreeMap<String, u64>,
}

impl Default for ModelOrder {
    fn default() -> Self {
        Self {
            revision: Uuid::new_v4(),
            models: Vec::new(),
            enabled_models: Some(BTreeSet::new()),
            excluded_models: Default::default(),
            sale_discounts: Default::default(),
            image_prices: Default::default(),
        }
    }
}

// Decrypting a captured revision must not grant a second writer or start
// another account runtime. Only the exclusive owner can construct a Store.
struct InventoryFiles {
    key: Zeroizing<[u8; 32]>,
    context: String,
    path: PathBuf,
}

pub(super) struct Store {
    pub auth: zenith_relay_core::providers::access::AuthSwitches,
    files: InventoryFiles,
    _lock: fs::File,
    pub host_id: String,
    pub accounts: Vec<Account>,
    pub routes: Vec<AccountRouteGroup>,
    pub model_order: ModelOrder,
    pub pool_routing: Option<PoolRoutingPolicy>,
    pub automations: super::automations::Automations,
    pub moves: super::handoff::Journal,
    pub pending: Option<super::pool::operations::Pending>,
    // In-flight OAuth and import work cannot outlive an account removal.
    pub removal_epoch: u64,
    // In-process fence for projections calculated outside the inventory lock.
    inventory_epoch: AtomicU64,
}

#[derive(Deserialize, Serialize)]
struct Inventory {
    host_id: String,
    accounts: Vec<Account>,
    #[serde(default)]
    routes: Vec<AccountRouteGroup>,
    #[serde(default = "legacy_model_order")]
    model_order: ModelOrder,
    #[serde(default)]
    pool_routing: Option<PoolRoutingPolicy>,
    #[serde(default)]
    automations: super::automations::Automations,
    #[serde(default)]
    moves: super::handoff::Journal,
    #[serde(default)]
    pending: Option<super::pool::operations::Pending>,
}

fn legacy_model_order() -> ModelOrder {
    ModelOrder {
        enabled_models: None,
        ..ModelOrder::default()
    }
}

impl InventoryFiles {
    fn private_directory(directory: &Path) -> Result<PathBuf, &'static str> {
        let directory = crate::vault::safe_path(directory).map_err(|_| ERROR)?;
        if !directory
            .metadata()
            .is_ok_and(|m| m.is_dir() && crate::file_mode::owner_only(&m))
        {
            return Err(ERROR);
        }
        Ok(directory)
    }

    fn existing(origin: &str, directory: &Path) -> Result<Self, &'static str> {
        let key =
            crate::vault::read_operator_key(&directory.join("accounts.key")).map_err(|_| ERROR)?;
        let context = if super::local_origin(origin) {
            format!("relay:localhost-accounts:v1:{origin}")
        } else {
            format!("relay:server-accounts:v1:{origin}")
        };
        Ok(Self {
            key,
            context,
            path: directory.join("accounts.zhv"),
        })
    }

    // Offline recovery needs the same exclusive lock but must never generate a
    // key, create a blank inventory, migrate it or start the account runtime.
    fn locked(
        origin: &str,
        directory: &Path,
        web: Option<&Path>,
    ) -> Result<(Self, bool, fs::File), &'static str> {
        let directory = Self::private_directory(directory)?;
        let web = web.map(Path::canonicalize).transpose().map_err(|_| ERROR)?;
        if web
            .as_ref()
            .is_some_and(|web| directory.starts_with(web) || web.starts_with(&directory))
        {
            return Err(ERROR);
        }
        // Serialize use of this data directory across development instances.
        let exclusive = lock_file(
            &directory.join("workspace.lock"),
            "local account workspace is in use",
        )?;

        let path = directory.join("accounts.zhv");
        let has_inventory = present(&path)?;
        let key_path = directory.join("accounts.key");
        let has_key = present(&key_path)?;
        if (web.is_some() && has_key != has_inventory) || (web.is_none() && !has_key) {
            return Err("incomplete account workspace: restore the matching inventory and key");
        }
        if !has_key {
            let mut key = Zeroizing::new([0; 32]);
            SystemRandom::new().fill(key.as_mut()).map_err(|_| ERROR)?;
            crate::vault::write_private(&key_path, key.as_ref(), DisallowOverwrite)
                .map_err(|_| ERROR)?;
        }
        Ok((
            Self::existing(origin, &directory)?,
            has_inventory,
            exclusive,
        ))
    }

    fn read(&self, frame: &[u8]) -> Result<Inventory, &'static str> {
        let plain = self.envelope().open(&self.key, frame)?;
        let inventory: Inventory =
            serde_json::from_slice(&plain).map_err(|_| "invalid local accounts")?;
        if inventory.accounts.len() > MAX_ACCOUNTS {
            return Err("too many local accounts");
        }
        if inventory
            .pool_routing
            .as_ref()
            .is_some_and(|policy| !super::pool::rotation::valid(policy))
        {
            return Err("invalid local pool rotation policy");
        }
        inventory.moves.validate_inventory(&inventory.accounts)?;
        inventory.validate_routes()?;
        Ok(inventory)
    }

    fn envelope(&self) -> Envelope<'_> {
        Envelope::Hosted(self.context.as_bytes())
    }

    fn directory(&self) -> &Path {
        self.path.parent().expect("local account storage directory")
    }

    fn supply_key(&self) -> ring::hmac::Key {
        use ring::hmac::{HMAC_SHA256, Key, sign};
        let master = Key::new(HMAC_SHA256, self.key.as_ref());
        let domain = format!("relay-local-supply-v1\0{}", self.context);
        Key::new(HMAC_SHA256, sign(&master, domain.as_bytes()).as_ref())
    }

    fn inventory_id(&self, host: &str) -> Uuid {
        let tag = ring::hmac::sign(&self.supply_key(), format!("inventory\0{host}").as_bytes());
        Uuid::from_slice(&tag.as_ref()[..16]).expect("128-bit inventory ID")
    }
}

impl Store {
    pub fn open(origin: &str, directory: &Path, web: &Path) -> Result<Self, &'static str> {
        let (files, exists, exclusive) = InventoryFiles::locked(origin, directory, Some(web))?;
        let inventory = if exists {
            let frame = crate::vault::read_private(&files.path, LIMIT + OVERHEAD)
                .map_err(|_| "cannot read local accounts")?;
            files.read(&frame)?
        } else {
            Inventory {
                host_id: format!("urn:uuid:{}", Uuid::new_v4()),
                accounts: Vec::new(),
                routes: Vec::new(),
                model_order: ModelOrder::default(),
                pool_routing: None,
                automations: Default::default(),
                moves: Default::default(),
                pending: None,
            }
        };
        let mut store = Self {
            auth: Default::default(),
            files,
            _lock: exclusive,
            host_id: inventory.host_id,
            accounts: inventory.accounts,
            routes: inventory.routes,
            model_order: inventory.model_order,
            pool_routing: inventory.pool_routing,
            automations: inventory.automations,
            moves: inventory.moves,
            pending: inventory.pending,
            removal_epoch: 0,
            inventory_epoch: AtomicU64::new(0),
        };
        if !exists || super::pool::catalog::migrate_access(&mut store) {
            store.save(&store.accounts)?;
        }
        Ok(store)
    }

    pub(super) fn sidecar(&self, name: &str) -> PathBuf {
        self.directory().join(name)
    }

    pub(super) fn directory(&self) -> &Path {
        self.files.directory()
    }

    pub fn active_account(&self, id: Uuid) -> Option<&Account> {
        self.accounts
            .iter()
            .find(|row| row.id == id && row.trash.is_none())
    }

    pub fn is_selected(&self, id: Uuid) -> bool {
        let id = id.to_string();
        AccountRouteScope::resolve(&self.routes, &id).selected_id() == id
    }

    pub(super) fn device_profile_id<'a>(&'a self, id: &'a str) -> &'a str {
        AccountRouteScope::resolve(&self.routes, id).device_profile_id()
    }

    pub fn route_ids(&self, id: Uuid) -> impl Iterator<Item = Uuid> + '_ {
        let group = AccountRouteGroup::containing(&self.routes, &id.to_string());
        group
            .into_iter()
            .flat_map(|group| &group.account_ids)
            .filter_map(|member| Uuid::parse_str(member).ok())
            .chain(group.is_none().then_some(id))
    }

    pub fn trash_revision(&self, id: Uuid) -> Option<Uuid> {
        let selected = self.active_account(id)?;
        Some(selected.trash_revision(self.route_ids(id).filter_map(|id| self.active_account(id))))
    }

    pub fn notes_id(&self, id: Uuid) -> Uuid {
        AccountRouteGroup::containing(&self.routes, &id.to_string())
            .and_then(|group| group.notes_account_id.as_deref())
            .and_then(|notes| Uuid::parse_str(notes).ok())
            .unwrap_or(id)
    }

    #[cfg(feature = "local-account-workspace")]
    pub fn export_account(&self, id: Uuid, include_notes: bool) -> Option<AccountExportCredential> {
        let account = self.active_account(id)?;
        let notes = if include_notes {
            self.active_account(self.notes_id(id))
                .map(|owner| &owner.login_notes)
        } else {
            None
        };
        account.export(notes)
    }
}

impl Inventory {
    fn validate_routes(&self) -> Result<(), &'static str> {
        validate_account_route_groups(&self.routes)?;
        let accounts: HashMap<_, _> = self
            .accounts
            .iter()
            .map(|row| (row.id.to_string(), row))
            .collect();
        for group in &self.routes {
            let error = "invalid local account routes";
            let selected = accounts.get(&group.selected_account_id).ok_or(error)?;
            let mut methods = Vec::new();
            for id in &group.account_ids {
                let row = accounts.get(id).ok_or(error)?;
                if methods.contains(&row.method)
                    || row.trash.map(|t| t.id) != selected.trash.map(|t| t.id)
                    || (id != &group.selected_account_id && row.operating.in_pool)
                {
                    return Err(error);
                }
                methods.push(row.method);
            }
        }
        Ok(())
    }
}

impl Store {
    pub fn check_disposition(&self, id: Uuid, action: Disposition) -> Result<(), DispositionError> {
        use DispositionError::{Changed, Missing};
        let selected = self.accounts.iter().find(|a| a.id == id).ok_or(Missing)?;
        if !self.is_selected(id) {
            return Err(Changed);
        }
        match action {
            Disposition::Trash { revision } if self.trash_revision(id) == Some(revision) => Ok(()),
            Disposition::Restore { trash_id } | Disposition::Purge { trash_id }
                if selected.trash.map(|trash| trash.id) == Some(trash_id) =>
            {
                Ok(())
            }
            _ => Err(Changed),
        }
    }

    pub fn change_disposition(
        &mut self,
        id: Uuid,
        action: Disposition,
        now: u64,
    ) -> Result<PoolRoutingPolicy, DispositionError> {
        self.check_disposition(id, action)?;
        let members: Vec<_> = self.route_ids(id).collect();
        let mut next = self.accounts.clone();
        let mut routes = self.routes.clone();
        let removal = match action {
            Disposition::Trash { .. } => {
                let trash = Trash {
                    id: Uuid::new_v4(),
                    at_ms: now,
                };
                for row in next.iter_mut().filter(|row| members.contains(&row.id)) {
                    row.trash = Some(trash);
                    row.operating.in_pool = false;
                    row.operating.invalidate_observations();
                }
                true
            }
            Disposition::Restore { .. } | Disposition::Purge { .. } => {
                if matches!(action, Disposition::Restore { .. }) {
                    for row in next.iter_mut().filter(|row| members.contains(&row.id)) {
                        row.trash = None;
                        row.operating.enabled = false;
                    }
                    false
                } else {
                    next.retain(|row| !members.contains(&row.id));
                    routes.retain(|group| !group.contains(&id.to_string()));
                    true
                }
            }
        };
        let mut automations = self.automations.clone();
        if removal {
            automations.remove_accounts(&members, matches!(action, Disposition::Purge { .. }), now);
        }
        let (pool_routing, live_policy) = super::pool::rotation::inventory(&next, &routes)
            .prepare(self.pool_routing.as_ref())
            .map_err(|_| DispositionError::Storage)?;
        self.save_inventory(&next, &routes, &automations, pool_routing.as_ref())
            .map_err(|_| DispositionError::Storage)?;
        self.accounts = next;
        self.routes = routes;
        self.automations = automations;
        self.pool_routing = pool_routing;
        if removal {
            self.removal_epoch = self.removal_epoch.wrapping_add(1);
        }
        Ok(live_policy)
    }

    pub(super) fn inventory_epoch(&self) -> u64 {
        self.inventory_epoch.load(Ordering::Relaxed)
    }

    pub fn save(&self, accounts: &[Account]) -> Result<(), &'static str> {
        self.save_with_routes(accounts, &self.routes)
    }

    pub(super) fn save_model_order(&mut self, order: ModelOrder) -> Result<(), &'static str> {
        let previous = std::mem::replace(&mut self.model_order, order);
        if let Err(error) = self.save(&self.accounts) {
            self.model_order = previous;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn save_pool_routing(
        &mut self,
        policy: PoolRoutingPolicy,
    ) -> Result<(), &'static str> {
        let previous = self.pool_routing.replace(policy);
        if let Err(error) = self.save(&self.accounts) {
            self.pool_routing = previous;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn save_automations(
        &mut self,
        automations: super::automations::Automations,
    ) -> Result<(), &'static str> {
        let previous = std::mem::replace(&mut self.automations, automations);
        if let Err(error) = self.save(&self.accounts) {
            self.automations = previous;
            return Err(error);
        }
        Ok(())
    }

    pub fn save_with_routes(
        &self,
        accounts: &[Account],
        routes: &[AccountRouteGroup],
    ) -> Result<(), &'static str> {
        self.save_inventory(
            accounts,
            routes,
            &self.automations,
            self.pool_routing.as_ref(),
        )
    }

    pub(super) fn save_inventory(
        &self,
        accounts: &[Account],
        routes: &[AccountRouteGroup],
        automations: &super::automations::Automations,
        pool_routing: Option<&PoolRoutingPolicy>,
    ) -> Result<(), &'static str> {
        if self.pending.is_some() {
            return Err("a private account edit awaits reconciliation");
        }
        self.write_inventory(accounts, routes, automations, pool_routing, None)
    }

    pub(super) fn pending_ticket(&self) -> Option<Uuid> {
        self.pending.as_ref().map(|intent| intent.ticket)
    }

    pub(super) fn stage_edit(
        &mut self,
        intent: super::pool::operations::Pending,
    ) -> Result<(), &'static str> {
        if self.pending.is_some() {
            return Err("a private account edit is already prepared");
        }
        self.write_inventory(
            &self.accounts,
            &self.routes,
            &self.automations,
            self.pool_routing.as_ref(),
            Some(&intent),
        )?;
        self.pending = Some(intent);
        Ok(())
    }

    fn write_inventory(
        &self,
        accounts: &[Account],
        routes: &[AccountRouteGroup],
        automations: &super::automations::Automations,
        pool_routing: Option<&PoolRoutingPolicy>,
        pending: Option<&super::pool::operations::Pending>,
    ) -> Result<(), &'static str> {
        if accounts.len() > MAX_ACCOUNTS {
            return Err("too many local accounts");
        }
        self.moves.validate_inventory(accounts)?;
        #[derive(Serialize)]
        struct Snapshot<'a> {
            host_id: &'a str,
            accounts: &'a [Account],
            #[serde(skip_serializing_if = "<[AccountRouteGroup]>::is_empty")]
            routes: &'a [AccountRouteGroup],
            model_order: &'a ModelOrder,
            #[serde(skip_serializing_if = "Option::is_none")]
            pool_routing: Option<&'a PoolRoutingPolicy>,
            automations: &'a super::automations::Automations,
            #[serde(skip_serializing_if = "super::handoff::Journal::is_empty")]
            moves: &'a super::handoff::Journal,
            #[serde(skip_serializing_if = "Option::is_none")]
            pending: Option<&'a super::pool::operations::Pending>,
        }
        let plain = zenith_relay_core::bounded_json::to_zeroizing_vec_with_limit(
            &Snapshot {
                host_id: &self.host_id,
                accounts,
                routes,
                model_order: &self.model_order,
                pool_routing,
                automations,
                moves: &self.moves,
                pending,
            },
            LIMIT,
        )
        .map_err(|error| match error.io_error_kind() {
            Some(std::io::ErrorKind::FileTooLarge) => "local account workspace is full",
            _ => "cannot encode local accounts",
        })?;
        let frame = self.files.envelope().seal(&self.files.key, &plain)?;
        crate::vault::write_private(&self.files.path, &frame, AllowOverwrite)
            .map_err(|_| "cannot save local accounts")?;
        self.inventory_epoch.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn saved_membership(&self, id: Uuid) -> Option<bool> {
        let frame = crate::vault::read_private(&self.files.path, LIMIT + OVERHEAD).unwrap();
        let plain = self.files.envelope().open(&self.files.key, &frame).unwrap();
        let inventory: Inventory = serde_json::from_slice(&plain).unwrap();
        inventory
            .accounts
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.operating.in_pool)
    }

    pub(super) fn supply_key(&self) -> ring::hmac::Key {
        self.files.supply_key()
    }

    pub(super) fn inventory_id(&self) -> Uuid {
        self.files.inventory_id(&self.host_id)
    }

    pub(super) async fn bind_server(
        &self,
        pool: &sqlx::PgPool,
        origin: &str,
        endpoint: &str,
    ) -> Result<(), &'static str> {
        let ok: bool =
            sqlx::query_scalar("SELECT relay_hosted.bind_server_account_store($1,$2,$3)")
                .bind(origin)
                .bind(endpoint)
                .bind(self.inventory_id())
                .fetch_one(pool)
                .await
                .map_err(|_| "cannot verify the server account inventory")?;
        ok.then_some(())
            .ok_or("server account inventory or endpoint mismatch")
    }

    pub fn pool_key(&self) -> Result<Zeroizing<String>, &'static str> {
        let path = self.sidecar("pool.key");
        if !present(&path)? {
            let mut random = Zeroizing::new([0; 32]);
            SystemRandom::new()
                .fill(random.as_mut())
                .map_err(|_| ERROR)?;
            let secret = Zeroizing::new(hex::encode(random.as_ref()));
            crate::vault::write_private(&path, secret.as_bytes(), DisallowOverwrite)
                .map_err(|_| ERROR)?;
        }
        let bytes = crate::vault::read_private(&path, 64).map_err(|_| ERROR)?;
        if bytes.len() != 64 || !bytes.iter().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid local pool key");
        }
        Ok(Zeroizing::new(
            std::str::from_utf8(&bytes).map_err(|_| ERROR)?.into(),
        ))
    }
}

fn lock_file(path: &Path, busy: &'static str) -> Result<fs::File, &'static str> {
    present(path)?;
    let exclusive = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|_| ERROR)?;
    exclusive.try_lock().map_err(|_| busy)?;
    Ok(exclusive)
}

fn present(path: &Path) -> Result<bool, &'static str> {
    match path.symlink_metadata() {
        Ok(meta)
            if meta.is_file()
                && !zenith_relay_core::regular_file::is_link_or_reparse_point(&meta) =>
        {
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err(ERROR),
    }
}

#[cfg(test)]
pub(super) fn fixture_store(root: &Path) -> Store {
    let web = root.join("web");
    let private = root.join("private");
    fs::create_dir_all(&web).unwrap();
    fs::create_dir_all(&private).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    }
    Store::open("https://localhost:14742", &private, &web).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_or_mismatched_restore_never_initializes_an_empty_inventory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let store = fixture_store(root);
        let id = store.inventory_id();
        let inventory = store.files.path.clone();
        let key = store.sidecar("accounts.key");
        let frame = fs::read(&inventory).unwrap();
        let private = store.directory().to_owned();
        let web = root.join("web");
        let open = || Store::open("https://localhost:14742", &private, &web);
        drop(store);
        for path in [&inventory, &key] {
            let offline = root.join("offline");
            fs::rename(path, &offline).unwrap();
            assert!(open().is_err());
            assert!(!path.exists());
            fs::rename(&offline, path).unwrap();
            assert_eq!(open().unwrap().inventory_id(), id);
        }
        let offline = root.join("original-key");
        fs::rename(&key, &offline).unwrap();
        crate::vault::write_private(&key, &[0x43; 32], DisallowOverwrite).unwrap();
        assert!(open().is_err());
        assert_eq!(fs::read(&inventory).unwrap(), frame);
        fs::rename(&key, root.join("unrelated-key")).unwrap();
        fs::rename(&offline, &key).unwrap();
        assert_eq!(open().unwrap().inventory_id(), id);
    }

    #[test]
    fn login_notes_patch_preserves_omitted_fields_and_can_clear_a_value() {
        let mut saved = LoginNotes {
            email: "saved@example.test".into(),
            email_link: String::new(),
            password: "synthetic".into(),
            phone: String::new(),
            totp_secret: String::new(),
        };
        let edited: LoginNotesPatch = serde_json::from_value(serde_json::json!({
            "email": " new@example.test ",
            "emailLink": "https://mail.example.test/key?orderNo=fixture",
            "phone": "not a phone number",
            "totpSecret": "GEZD GNBV-GY3T QOJQ",
        }))
        .unwrap();
        saved.apply(&edited).unwrap();
        assert_eq!(saved.email, "new@example.test");
        assert_eq!(saved.password, "synthetic");
        assert!(saved.phone.is_empty());
        assert_eq!(saved.totp_secret, "GEZDGNBVGY3TQOJQ");
        saved
            .apply(&serde_json::from_str(r#"{"password":""}"#).unwrap())
            .unwrap();
        assert!(saved.password.is_empty());
        let mut saved: LoginNotes =
            serde_json::from_value(serde_json::to_value(saved).unwrap()).unwrap();
        let invalid = serde_json::from_str(r#"{"emailLink":"not a link","email":""}"#).unwrap();
        assert!(saved.apply(&invalid).is_err());
        assert_eq!(saved.email, "new@example.test");
        assert_eq!(
            saved.email_link,
            "https://mail.example.test/key?orderNo=fixture"
        );
        saved
            .apply(&serde_json::from_str(r#"{"emailLink":""}"#).unwrap())
            .unwrap();
        assert!(saved.email_link.is_empty());
        let legacy = serde_json::to_value(saved).unwrap();
        assert!(legacy.get("emailLink").is_none());
        assert!(
            serde_json::from_value::<LoginNotes>(legacy)
                .unwrap()
                .email_link
                .is_empty()
        );
    }
}
