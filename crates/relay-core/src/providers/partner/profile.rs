//! Private profile facts come only from the issuer's authenticated reply.
//! The sign-in receipt is a separate, closed projection with no free text.
use super::*;
use zeroize::Zeroize;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub subject: Option<String>,
    pub workspace: Option<String>,
    pub name: Option<String>,
    pub email: Option<String>,
    pub organization: Option<String>,
    pub organization_type: Option<String>,
    pub rate_limit_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    pub subscription_active: Option<bool>,
    pub observed_at_ms: u64,
}

impl Drop for Profile {
    fn drop(&mut self) {
        self.subject.zeroize();
        self.workspace.zeroize();
        self.name.zeroize();
        self.email.zeroize();
        self.organization.zeroize();
        self.organization_type.zeroize();
        self.rate_limit_tier.zeroize();
        self.current_tier.zeroize();
        self.paid_tier.zeroize();
        self.region.zeroize();
    }
}

impl Profile {
    pub fn capture(mut self, identity: Option<&[&str]>) -> Option<Self> {
        if let Some([subject, rest @ ..]) = identity {
            self.subject = Some((*subject).into());
            self.workspace = rest.first().map(|value| (*value).into());
        } else if self.subscription_active.is_none() {
            return None;
        }
        self.observed_at_ms = crate::unix_time_ms();
        Some(self)
    }
}

// Optional display fields are not identity, authorization or pricing evidence.
// Malformed metadata must not invalidate an otherwise verified login.
pub(super) fn label(value: &serde_json::Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.len() <= 256 && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}
