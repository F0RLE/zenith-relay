//! The vault binds each grant to its authority and slot. Renewable grants
//! supply a bearer; a non-renewable plan uses only the approved key and route.
use super::{Error, ProvisionResult, Purpose, Result, Vault, WebUpload, lock_transaction};
use crate::outbound::{Network, auth_client, text_wire, vertex_endpoint};
use sqlx::{Postgres, Transaction};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::Mutex;
use uuid::Uuid;
use zenith_relay_core::providers::{
    access::{GrantInfo, RENEW_AHEAD_MS as RENEW_AHEAD},
    connectors::GrantClaim,
    device,
    keys::{KeyConnector, KeyEndpoint, SubscriptionKey},
    partner::{self, Access, Application, Provider},
    vertex,
};
use zenith_relay_core::unix_time_ms;
use zeroize::Zeroizing;

#[cfg(test)]
const HF_ENDPOINT: &str = "https://router.huggingface.co/v1/chat/completions";

fn device_endpoint(endpoint: &str) -> bool {
    KeyEndpoint::hosted(KeyConnector::Huggingface, endpoint, text_wire(endpoint)).is_some()
}

pub(super) const MAGIC: &str = "Relay source grant v1\n";
const CACHE_LIMIT: usize = 1024;

mod partner_renewal;
mod renewal;
mod status;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Issuers {
    device: Option<(String, reqwest::Client, bool)>,
    vertex: Option<reqwest::Client>,
    partners: HashMap<Provider, (Application, reqwest::Client)>,
    plans: Vec<SubscriptionKey>,
    cache: Mutex<HashMap<[u8; 32], Arc<Mutex<Cached>>>>,
}

#[derive(Default)]
struct Cached {
    token: Zeroizing<String>,
    expires: u64,
    retry_at: u64,
}

impl Issuers {
    async fn cell(&self, key: [u8; 32]) -> Result<Arc<Mutex<Cached>>> {
        let mut cache = self.cache.lock().await;
        if cache.len() >= CACHE_LIMIT && !cache.contains_key(&key) {
            let now = unix_time_ms();
            cache.retain(|_, slot| {
                Arc::strong_count(slot) > 1
                    || slot
                        .try_lock()
                        .is_ok_and(|v| v.expires.max(v.retry_at) > now)
            });
            if cache.len() >= CACHE_LIMIT {
                // Never evict an in-flight exchange and start a second one.
                let idle = cache
                    .iter()
                    .filter(|(_, slot)| Arc::strong_count(slot) == 1)
                    .min_by_key(|(_, slot)| slot.try_lock().map_or(u64::MAX, |v| v.expires))
                    .map(|(id, _)| *id)
                    .ok_or(Error::Storage)?;
                cache.remove(&idle);
            }
        }
        Ok(cache.entry(key).or_default().clone())
    }
}

#[derive(PartialEq)]
pub(crate) struct GrantTarget {
    pub(crate) source: Uuid,
    pub(crate) endpoint: String,
    pub(crate) ttl: u64,
    rebind_from: Option<String>,
}

enum Grant {
    Device(device::StoredGrant),
    Vertex(Box<vertex::StoredGrant>),
    Partner(Box<partner::StoredGrant>),
    Plan(SubscriptionKey, Zeroizing<String>),
}

enum GrantUpload<'a> {
    Issued { expires: u64, encoded: &'a str },
    SubscriptionKey,
}

impl Grant {
    fn plan(&self) -> Option<SubscriptionKey> {
        match self {
            Self::Plan(plan, _) => Some(*plan),
            _ => None,
        }
    }

    fn claim(&self, endpoint: &str) -> Result<GrantClaim> {
        match self {
            Self::Device(grant) => grant.claim().ok_or(Error::Invalid),
            Self::Vertex(grant) => Ok(grant.claim()),
            Self::Partner(grant) => Ok(grant.claim()),
            Self::Plan(plan, _) => plan
                .hosted_base(endpoint, text_wire(endpoint))
                .and_then(|base| plan.claim(base))
                .ok_or(Error::Invalid),
        }
    }

    fn check_issuer(&self, issuers: &Issuers) -> Result<()> {
        let active = match self {
            Self::Device(g) => issuers
                .device
                .as_ref()
                .is_some_and(|(id, ..)| g.issued_to(id)),
            Self::Vertex(_) => issuers.vertex.is_some(),
            Self::Partner(g) => issuers
                .partners
                .get(&g.provider())
                .is_some_and(|(app, _)| app.access == Access::Hosted && g.issued_to(app)),
            Self::Plan(plan, _) => issuers.plans.contains(plan),
        };
        active.then_some(()).ok_or(Error::Stale)
    }

    fn parse(source: Uuid, endpoint: &str, raw: &[u8]) -> Result<Self> {
        let (expires, payload) = std::str::from_utf8(raw)
            .ok()
            .and_then(|v| v.strip_prefix(MAGIC))
            .and_then(|v| v.split_once('\n'))
            .ok_or(Error::Invalid)?;
        let id = source.to_string();
        if expires == "subscription_key" {
            let (bound_id, payload) = payload.split_once('\n').ok_or(Error::Invalid)?;
            let (bound_endpoint, payload) = payload.split_once('\n').ok_or(Error::Invalid)?;
            let (kind, key) = payload.split_once('\n').ok_or(Error::Invalid)?;
            let plan = SubscriptionKey::ALL
                .into_iter()
                .find(|k| k.name() == kind)
                .ok_or(Error::Invalid)?;
            if source.is_nil()
                || bound_id != id
                || bound_endpoint != endpoint
                || !zenith_relay_hosted_device::valid_source_provider_key(key.as_bytes())
                || plan.validate(endpoint, text_wire(endpoint), key).is_none()
            {
                return Err(Error::Invalid);
            }
            return Ok(Self::Plan(plan, Zeroizing::new(key.to_owned())));
        }
        let expires = expires.parse().map_err(|_| Error::Invalid)?;
        if device_endpoint(endpoint) {
            device::StoredGrant::read(&id, expires, payload)
                .map(Self::Device)
                .ok_or(Error::Invalid)
        } else if vertex_endpoint(endpoint) {
            vertex::StoredGrant::read(&id, endpoint, expires, payload)
                .map(Box::new)
                .map(Self::Vertex)
                .ok_or(Error::Invalid)
        } else if let Some(provider) = Provider::for_endpoint(endpoint) {
            partner::StoredGrant::read(provider, &id, expires, payload)
                .filter(|grant| grant.accepts_hosted_endpoint(endpoint))
                .map(Box::new)
                .map(Self::Partner)
                .ok_or(Error::Invalid)
        } else {
            Err(Error::Invalid)
        }
    }

    fn can_replace(&self, old: &Self, issuers: &Issuers) -> bool {
        match (self, old) {
            (Self::Device(a), Self::Device(b)) => a.same_principal(b),
            (Self::Vertex(a), Self::Vertex(b)) => a.same_principal(b),
            (Self::Partner(a), Self::Partner(b)) => {
                a.same_principal(b)
                    || issuers
                        .partners
                        .get(&a.provider())
                        .is_some_and(|(app, _)| a.replaces_muse(b, app))
            }
            // A key has no verified subject. Both frames were opened for
            // the same slot and exact endpoint; replacement bumps revision.
            (Self::Plan(a, _), Self::Plan(b, _)) => a == b,
            _ => false,
        }
    }

    fn token(&self, source: &str, issuers: &Issuers) -> Option<&str> {
        match self {
            Self::Device(g) => g.token(source),
            Self::Vertex(g) => g.token(source),
            Self::Partner(g) => g.token(source, &issuers.partners.get(&g.provider())?.0),
            Self::Plan(_, key) => Some(key.as_str()),
        }
    }
}

impl Vault {
    pub(crate) fn plan_enabled(&self, plan: SubscriptionKey, endpoint: &str) -> bool {
        self.grants.plans.contains(&plan)
            && plan.hosted_base(endpoint, text_wire(endpoint)).is_some()
    }

    /// Filter the quote before selecting a route. The protected slot, subject,
    /// expiry and audience are still checked again before dispatch.
    pub(crate) fn source_grant_enabled(&self, endpoint: &str) -> bool {
        if device_endpoint(endpoint) {
            self.grants.device.is_some()
        } else if vertex_endpoint(endpoint) {
            self.grants.vertex.is_some()
        } else {
            Provider::for_endpoint(endpoint)
                .and_then(|p| self.grants.partners.get(&p))
                .is_some_and(|(app, _)| app.access == Access::Hosted)
        }
    }

    pub fn with_source_authorization(
        mut self,
        network: &Network,
    ) -> std::result::Result<Self, &'static str> {
        network.validate_auth()?;
        let mut issuers = Issuers {
            plans: network.subscription_keys(),
            ..Default::default()
        };
        for entry in &network.partner_oauth {
            let app = entry.registration();
            if app.access != Access::Off {
                issuers
                    .partners
                    .insert(app.provider, (app, entry.client()?));
            }
        }
        if let Some(app) = &network.huggingface_device {
            issuers.device = Some((
                app.client_id.clone(),
                auth_client("huggingface.co", app.ipv4)?,
                app.include_profile,
            ));
        }
        if let Some(ip) = network.vertex_auth_ipv4 {
            issuers.vertex = Some(auth_client("oauth2.googleapis.com", ip)?);
        }
        self.grants = Arc::new(issuers);
        Ok(self)
    }

    pub(crate) fn device_issuer(&self) -> Option<(&str, &reqwest::Client, bool)> {
        self.grants
            .device
            .as_ref()
            .map(|(id, client, profile)| (id.as_str(), client, *profile))
    }

    pub(crate) fn partner_issuer(
        &self,
        endpoint: &str,
        upload: &WebUpload,
    ) -> Option<&(Application, reqwest::Client)> {
        self.grants.partners.values().find(|(app, _)| {
            upload.partner_matches(app.provider) && crate::outbound::partner_allows(app, endpoint)
        })
    }

    pub(crate) async fn finish_verification(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
    ) -> Result<()> {
        let mut tx = self.begin_web_upload(origin, op, false).await?;
        let target = self.target(&mut tx, origin, op, upload).await?;
        if !target.endpoint.starts_with("urn:relay:verify:") {
            return Err(Error::Invalid);
        }
        let done: bool =
            sqlx::query_scalar("SELECT relay_hosted.finish_partner_verification($1,$2,$3,$4)")
                .bind(origin)
                .bind(self.installation)
                .bind(op)
                .bind(upload.verifier_digest().as_ref())
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| Error::Database)?;
        if !done {
            return Err(Error::Stale);
        }
        tx.commit().await.map_err(|_| Error::Database)
    }

    async fn target(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
    ) -> Result<GrantTarget> {
        let query = if upload.copilot_rebind() {
            "SELECT * FROM relay_hosted.web_copilot_rebind_target($1,$2,$3,$4)"
        } else {
            "SELECT t.*,NULL::text FROM relay_hosted.web_grant_target($1,$2,$3,$4) t"
        };
        let (source, endpoint, mac, ttl, rebind_from): (
            Uuid,
            String,
            Vec<u8>,
            i64,
            Option<String>,
        ) = sqlx::query_as(query)
            .bind(origin)
            .bind(self.installation)
            .bind(op)
            .bind(upload.verifier_digest().as_ref())
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| Error::Database)?
            .ok_or(Error::Stale)?;
        let body = upload.verified_body(&mac)?;
        if source.is_nil()
            || op.is_nil()
            || upload.copilot_rebind() != rebind_from.is_some()
            || ttl <= 0
            || !(device_endpoint(&endpoint) && body == WebUpload::HUGGINGFACE
                || vertex_endpoint(&endpoint) && upload.vertex_document().is_some()
                || upload.grant_status() && self.source_grant_enabled(&endpoint)
                || self.partner_issuer(&endpoint, upload).is_some())
        {
            return Err(Error::Stale);
        }
        Ok(GrantTarget {
            source,
            endpoint,
            ttl: ttl as u64,
            rebind_from,
        })
    }

    pub(crate) async fn grant_target(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
    ) -> Result<GrantTarget> {
        let mut tx = self.begin_web_upload(origin, op, false).await?;
        let target = self.target(&mut tx, origin, op, upload).await?;
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(target)
    }

    pub(crate) async fn vertex_upload(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
    ) -> Result<Option<(Uuid, GrantInfo)>> {
        let client = self.grants.vertex.as_ref().ok_or(Error::Stale)?;
        let target = self.grant_target(origin, op, upload).await?;
        let document = upload.vertex_document().ok_or(Error::Invalid)?;
        let account = vertex::ServiceAccount::parse(document).map_err(|_| Error::Invalid)?;
        let location = account
            .location_for(&target.endpoint)
            .ok_or(Error::Invalid)?;
        let grant = account
            .authorize_with_client(target.source.to_string(), location, client)
            .await
            .map_err(|_| Error::Invalid)?;
        let payload = grant.encode().map_err(|_| Error::Invalid)?;
        let saved = self
            .commit_grant(origin, op, upload, grant.expires_at_ms(), &payload)
            .await?;
        Ok(saved.map(|id| (id, grant.info())))
    }

    pub(crate) async fn commit_grant(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
        expires: u64,
        encoded: &str,
    ) -> Result<Option<Uuid>> {
        self.store_grant(origin, op, upload, GrantUpload::Issued { expires, encoded })
            .await
    }

    pub(crate) async fn commit_subscription_key(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
    ) -> Result<Option<Uuid>> {
        self.store_grant(origin, op, upload, GrantUpload::SubscriptionKey)
            .await
    }

    async fn subscription_target(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
    ) -> Result<(Uuid, String, Zeroizing<String>)> {
        let (source, endpoint, plan, mac): (Uuid, String, String, Vec<u8>) =
            sqlx::query_as("SELECT * FROM relay_hosted.web_subscription_target($1,$2,$3,$4)")
                .bind(origin)
                .bind(self.installation)
                .bind(op)
                .bind(upload.verifier_digest().as_ref())
                .fetch_optional(&mut **tx)
                .await
                .map_err(|_| Error::Database)?
                .ok_or(Error::Stale)?;
        upload.verified_body(&mac)?;
        let payload = std::str::from_utf8(upload.subscription().ok_or(Error::Invalid)?)
            .map_err(|_| Error::Invalid)?;
        if payload
            .split_once('\n')
            .is_none_or(|(kind, _)| kind != plan)
        {
            return Err(Error::Invalid);
        }
        let raw = Zeroizing::new(format!(
            "{MAGIC}subscription_key\n{source}\n{endpoint}\n{payload}"
        ));
        Ok((source, endpoint, raw))
    }

    async fn store_grant(
        &self,
        origin: &str,
        op: Uuid,
        upload: &WebUpload,
        kind: GrantUpload<'_>,
    ) -> Result<Option<Uuid>> {
        let mut tx = self.begin_web_upload(origin, op, false).await?;
        let digest = upload.verifier_digest();
        let mut rebind_from = None;
        let (source, endpoint, raw) = match kind {
            GrantUpload::Issued { expires, encoded } => {
                if upload.grant_status() {
                    return Err(Error::Invalid);
                }
                let target = self.target(&mut tx, origin, op, upload).await?;
                rebind_from = target.rebind_from;
                let raw = Zeroizing::new(format!("{MAGIC}{expires}\n{encoded}"));
                (target.source, target.endpoint, raw)
            }
            GrantUpload::SubscriptionKey => {
                self.subscription_target(&mut tx, origin, op, upload)
                    .await?
            }
        };
        let grant = Grant::parse(source, &endpoint, raw.as_bytes())?;
        grant.check_issuer(&self.grants)?;
        let (approved, edit): (Uuid, Option<String>) = sqlx::query_as(
            "SELECT source_id,edit_route FROM relay_hosted.web_source_upload_plan($1,$2,$3,$4)",
        )
        .bind(origin)
        .bind(self.installation)
        .bind(op)
        .bind(digest.as_ref())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Error::Database)?
        .ok_or(Error::Stale)?;
        lock_transaction(&mut tx, true).await?;
        self.verify_marker()?;
        let pending = edit.is_none()
            && matches!(&grant, Grant::Partner(g)
                if self.grants.partners.get(&g.provider()).is_some_and(|(app, _)|
                    g.can_store_pending(&source.to_string(), app)));
        if !pending {
            grant
                .token(&source.to_string(), &self.grants)
                .ok_or(Error::Stale)?;
        }
        let claim = grant.claim(&endpoint)?;
        let tag = self.files.grant_capacity_tag(claim.capacity())?;
        let issuer = claim
            .exclusive_issuer()
            .map(|key| self.files.grant_capacity_tag(key))
            .transpose()?;
        // A creation permit cannot authorize replacing another connection.
        // Only verified owners are unique in storage. Issuer-wide conflicts
        // are resolved atomically at admission, not during login.
        let owned: Option<bool> = sqlx::query_scalar(
            "SELECT bool_and(connection_id=$4 AND capacity_tag=$2
                             AND issuer_tag IS NOT DISTINCT FROM $3)
               FROM relay_hosted.source_grant_capacity
              WHERE installation_id=$1
                AND (connection_id=$4 OR ($5 AND capacity_tag=$2))",
        )
        .bind(self.installation)
        .bind(tag.as_ref())
        .bind(issuer.as_ref().map(AsRef::as_ref))
        .bind(source)
        .bind(claim.verified())
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Error::Database)?;
        if owned == Some(false)
            || (owned.is_some() && edit.as_deref() != Some("keep"))
            || (rebind_from.is_some() && owned != Some(true))
        {
            return Err(Error::Conflict);
        }
        if edit.as_deref() == Some("keep") {
            let (id, revision) = self
                .prepare_web_edit(&mut tx, origin, op, &digest, true)
                .await?;
            if id != source {
                return Err(Error::Stale);
            }
            let old = self.provider_for_edit(&mut tx, source, revision).await?;
            let prior = Grant::parse(source, rebind_from.as_deref().unwrap_or(&endpoint), &old)?;
            let allowed = if rebind_from.is_some() {
                match (&grant, &prior, self.grants.partners.get(&Provider::Copilot)) {
                    (Grant::Partner(next), Grant::Partner(saved), Some((app, _))) => {
                        // parse checked the approved endpoint against the newly
                        // issued child. The old frame is checked at its own URL.
                        next.route()
                            .is_some_and(|route| next.rebinds_copilot(saved, app, route.base_url))
                    }
                    _ => false,
                }
            } else {
                grant.can_replace(&prior, &self.grants)
            };
            if !allowed {
                return Err(Error::Conflict);
            }
            self.put_slot(&mut tx, source, Purpose::Provider, revision, raw.as_bytes())
                .await?;
        } else {
            if edit.is_some()
                || source != approved
                || self
                    .stage_validated(&mut tx, op, source, raw.as_bytes(), None)
                    .await?
                    != ProvisionResult::Created
            {
                return Err(Error::Conflict);
            }
            if !self.finish_web_source(&mut tx, origin, op, &digest).await? {
                return Err(Error::Stale);
            }
        }
        if owned.is_none() {
            let inserted = sqlx::query(
                "INSERT INTO relay_hosted.source_grant_capacity
                 (installation_id,connection_id,capacity_tag,included,plan_connector,issuer_tag,shared)
                 VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
            )
            .bind(self.installation)
            .bind(source)
            .bind(tag.as_ref())
            .bind(matches!(grant, Grant::Partner(_) | Grant::Plan(..)))
            .bind(grant.plan().map(SubscriptionKey::name))
            .bind(issuer.as_ref().map(AsRef::as_ref))
            .bind(!claim.verified())
            .execute(&mut *tx)
            .await
            .map_err(|_| Error::Database)?;
            if inserted.rows_affected() != 1 {
                return Err(Error::Conflict);
            }
        }
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(Some(source))
    }

    pub(crate) async fn source_bearer(
        &self,
        id: Uuid,
        endpoint: &str,
        revision: i64,
        raw: &[u8],
        proxied: bool,
    ) -> Result<(Zeroizing<String>, Option<SubscriptionKey>)> {
        if !raw.starts_with(MAGIC.as_bytes()) {
            if vertex_endpoint(endpoint)
                || !crate::outbound::valid_metered_key(raw)
                || Provider::for_endpoint(endpoint).is_some_and(Provider::grant_only)
            {
                return Err(Error::Invalid);
            }
            let key = std::str::from_utf8(raw).map_err(|_| Error::Invalid)?;
            return Ok((Zeroizing::new(key.to_owned()), None));
        }
        if proxied {
            return Err(Error::Invalid);
        }
        let source = id.to_string();
        if !vertex_endpoint(endpoint) {
            let grant = Grant::parse(id, endpoint, raw)?;
            grant.check_issuer(&self.grants)?;
            if let Grant::Partner(g) = &grant
                && (g.provider() == Provider::MuseCode
                    || g.expires_at_ms() <= unix_time_ms().saturating_add(RENEW_AHEAD))
                && g.has_renewal()
            {
                let (app, http) = self
                    .grants
                    .partners
                    .get(&g.provider())
                    .ok_or(Error::Stale)?;
                let binding = renewal::Binding::new(id, endpoint, revision, raw);
                let token = binding
                    .partner_access(self, g, app, async |grant| grant.renew(app, http).await)
                    .await?;
                return Ok((token, None));
            }
            let token = grant.token(&source, &self.grants).ok_or(Error::Stale)?;
            return Ok((Zeroizing::new(token.to_owned()), grant.plan()));
        }
        let client = self.grants.vertex.as_ref().ok_or(Error::Stale)?;
        let renewal = renewal::Binding::new(id, endpoint, revision, raw);
        let token = renewal
            .access(self, raw, async |vertex| {
                vertex
                    .renew_with_client(client)
                    .await
                    .map_err(|_| Error::Storage)
            })
            .await?;
        Ok((token, None))
    }
}
