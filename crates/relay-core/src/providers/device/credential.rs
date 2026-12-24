use super::{Identity, Profile, timestamp, valid};
use crate::providers::connectors::{
    AccountConnector, AccountConnectorDescriptor, AccountProviderFamily, AccountSignInFlow,
    GrantCapacity, GrantClaim, eligible_pool_grant,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

#[derive(Clone, Copy)]
pub struct HuggingFace;

/// Private wire format for the protected slot, never a public source DTO.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Slot {
    source: String,
    principal: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    application: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capacity: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<Profile>,
    expires: u64,
    token: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

pub struct StoredGrant(Slot);

fn grant_info(expires: u64) -> crate::providers::access::GrantInfo {
    crate::providers::access::GrantInfo::new(expires, false, true, false)
}

impl Identity<'_> {
    pub fn info(&self) -> crate::providers::access::GrantInfo {
        grant_info(self.grant.expires_at_ms)
    }

    pub fn claim(&self, client: &str) -> GrantClaim {
        GrantClaim::principal(capacity(client, &self.subject), None)
    }

    pub fn encode(&self, source: &str, client: &str) -> Option<Zeroizing<String>> {
        StoredGrant::seal(
            source,
            client,
            &self.subject,
            self.grant.expires_at_ms,
            &self.grant.token,
            self.profile.clone(),
        )
    }
}

fn capacity(client: &str, subject: &str) -> GrantCapacity {
    GrantCapacity::derive(HuggingFace.connector_id(), &[client, subject])
}

impl AccountConnector for HuggingFace {
    type Grant = StoredGrant;

    fn connector_id(self) -> &'static str {
        "huggingface.device"
    }

    fn descriptor(self) -> AccountConnectorDescriptor {
        AccountConnectorDescriptor {
            id: self.connector_id().into(),
            provider_family: AccountProviderFamily::Huggingface,
            oauth_client_kind: None,
            sign_in_flow: AccountSignInFlow::DeviceAuthorization,
            alternate_flows: Vec::new(),
        }
    }

    fn owns_grant(self, binding: &str, grant: &StoredGrant) -> bool {
        valid(binding, 256) && grant.0.source == binding && grant.0.principal != [0; 32]
    }

    fn permits_pool(self, grant: &StoredGrant) -> bool {
        timestamp().is_ok_and(|now| now < grant.0.expires)
            && crate::providers::keys::KeyConnector::Huggingface.accepts_grant_token(&grant.0.token)
    }
}

impl StoredGrant {
    pub fn encode(
        source: &str,
        client: &str,
        subject: &str,
        expires: u64,
        token: &str,
    ) -> Option<Zeroizing<String>> {
        Self::seal(source, client, subject, expires, token, None)
    }

    fn seal(
        source: &str,
        client: &str,
        subject: &str,
        expires: u64,
        token: &str,
        profile: Option<Profile>,
    ) -> Option<Zeroizing<String>> {
        if !super::Attempt::valid_client_id(client) || !valid(subject, 255) {
            return None;
        }
        let principal = Sha256::new()
            .chain_update(b"huggingface\0")
            .chain_update(source.as_bytes())
            .chain_update([0])
            .chain_update(client.as_bytes())
            .chain_update([0])
            .chain_update(subject.as_bytes())
            .finalize()
            .into();
        let grant = Self(Slot {
            source: source.to_owned(),
            principal,
            application: Some(Sha256::digest(client.as_bytes()).into()),
            capacity: Some(*capacity(client, subject).as_bytes()),
            profile,
            expires,
            token: token.to_owned(),
        });
        grant.token(source)?;
        serde_json::to_string(&grant.0).ok().map(Zeroizing::new)
    }

    /// Read an expired slot to compare identities during reauthentication.
    /// Only `token` can expose the credential for discovery or execution.
    pub fn read(source: &str, expires: u64, raw: &str) -> Option<Self> {
        let grant = Self(serde_json::from_str(raw).ok()?);
        (HuggingFace.owns_grant(source, &grant) && grant.0.expires == expires).then_some(grant)
    }

    pub fn same_principal(&self, prior: &Self) -> bool {
        self.0.principal == prior.0.principal
            && self.0.source == prior.0.source
            && prior
                .0
                .application
                .is_none_or(|app| self.0.application == Some(app))
            && prior
                .0
                .capacity
                .is_none_or(|id| self.0.capacity == Some(id))
    }

    /// Earlier slots only held a source-bound principal. Never assume two
    /// such unknown owners are equal. Reauthentication upgrades the record.
    pub fn capacity(&self) -> Option<GrantCapacity> {
        self.0.capacity.map(GrantCapacity::from_sealed)
    }

    pub fn claim(&self) -> Option<GrantClaim> {
        self.capacity().map(|key| GrantClaim::principal(key, None))
    }

    /// Old Desktop grants cannot be compared across source-bound slots.
    /// Until verified again, let one stand alone, never alongside a sibling.
    pub fn pool_claim(&self) -> GrantClaim {
        let issuer = GrantCapacity::derive(HuggingFace.connector_id(), &[]);
        match self.capacity() {
            Some(key) => GrantClaim::principal(key, Some(issuer)),
            None => GrantClaim::shared(issuer),
        }
    }

    pub fn profile(&self) -> Option<&Profile> {
        self.0.profile.as_ref()
    }

    pub fn info(&self) -> crate::providers::access::GrantInfo {
        grant_info(self.0.expires)
    }

    /// A server installation may replace the configured public application.
    /// A prior grant cannot be silently carried over to that new client.
    pub fn issued_to(&self, client: &str) -> bool {
        self.0.application == Some(Sha256::digest(client.as_bytes()).into())
    }

    pub fn token(&self, source: &str) -> Option<&str> {
        eligible_pool_grant(HuggingFace, source, self).then_some(self.0.token.as_str())
    }
}
