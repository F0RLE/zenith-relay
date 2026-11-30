use std::fmt;

/// Refresh five minutes before expiry to leave time for exchange and persistence.
pub const TOKEN_REFRESH_SKEW_MS: u64 = 5 * 60_000;

pub fn access_token_is_usable(
    expires_at_ms: Option<u64>,
    now_ms: u64,
    refresh_skew_ms: u64,
) -> bool {
    expires_at_ms.is_none_or(|expires_at| expires_at > now_ms.saturating_add(refresh_skew_ms))
}

/// Token fields shared by exchange, storage and runtime. Each boundary validates
/// its own envelope before making the material usable.
#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) struct TokenMaterial {
    pub(crate) access_token: String,
    pub(crate) refresh_token: Option<String>,
    pub(crate) id_token: Option<String>,
    pub(crate) expires_at_ms: Option<u64>,
}

impl TokenMaterial {
    pub(crate) fn without_blank_grants(mut self) -> Self {
        self.refresh_token = crate::omit_blank(self.refresh_token);
        self.id_token = crate::omit_blank(self.id_token);
        self
    }

    pub(crate) fn requiring_access(self) -> Option<Self> {
        (!self.access_token.trim().is_empty()).then(|| self.without_blank_grants())
    }

    /// Omitted grants can be retained for the same authorization. Expiry
    /// describes the new access token and never inherits from the old one.
    pub(crate) fn retaining_grants_from(mut self, previous: &Self) -> Self {
        if self.refresh_token.is_none() {
            self.refresh_token.clone_from(&previous.refresh_token);
        }
        if self.id_token.is_none() {
            self.id_token.clone_from(&previous.id_token);
        }
        self
    }

    pub(crate) fn is_access_usable(&self, now_ms: u64, refresh_skew_ms: u64) -> bool {
        // Access-only connections keep their entire lifetime.
        let skew_ms = if self.refresh_token.is_some() {
            refresh_skew_ms
        } else {
            0
        };
        !self.access_token.is_empty() && access_token_is_usable(self.expires_at_ms, now_ms, skew_ms)
    }

    pub(crate) fn debug_fields(&self, debug: &mut fmt::DebugStruct<'_, '_>) {
        debug
            .field("access_token", &"[redacted]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[redacted]"),
            )
            .field("id_token", &self.id_token.as_ref().map(|_| "[redacted]"))
            .field("expires_at_ms", &self.expires_at_ms);
    }
}
