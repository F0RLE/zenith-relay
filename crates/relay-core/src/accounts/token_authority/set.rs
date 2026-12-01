use crate::accounts::{TokenMaterial, TokenVersion};
use std::fmt;

#[derive(Clone, Eq, PartialEq)]
pub struct TokenSet {
    material: TokenMaterial,
    issued_at_ms: u64,
    generation: u64,
}

impl TokenSet {
    pub fn new(
        access_token: impl Into<String>,
        refresh_token: Option<String>,
        id_token: Option<String>,
        expires_at_ms: Option<u64>,
        issued_at_ms: u64,
        generation: u64,
    ) -> Result<Self, &'static str> {
        let material = TokenMaterial {
            access_token: access_token.into(),
            refresh_token,
            id_token,
            expires_at_ms,
        };
        Self::from_material(material, issued_at_ms, generation)
    }

    pub(crate) fn from_material(
        material: TokenMaterial,
        issued_at_ms: u64,
        generation: u64,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            material: material
                .requiring_access()
                .ok_or("access token must not be empty")?,
            issued_at_ms,
            generation,
        })
    }

    pub fn access_only(
        access_token: impl Into<String>,
        expires_at_ms: Option<u64>,
        issued_at_ms: u64,
    ) -> Result<Self, &'static str> {
        Self::new(access_token, None, None, expires_at_ms, issued_at_ms, 0)
    }

    pub fn access_token(&self) -> &str {
        &self.material.access_token
    }

    pub(crate) fn material(&self) -> &TokenMaterial {
        &self.material
    }

    pub fn refresh_token(&self) -> Option<&str> {
        self.material.refresh_token.as_deref()
    }

    pub fn id_token(&self) -> Option<&str> {
        self.material.id_token.as_deref()
    }

    pub fn expires_at_ms(&self) -> Option<u64> {
        self.material.expires_at_ms
    }

    pub fn issued_at_ms(&self) -> u64 {
        self.issued_at_ms
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn version(&self) -> TokenVersion {
        TokenVersion::known(self.generation, self.issued_at_ms)
    }

    pub fn is_access_usable(&self, now_ms: u64, refresh_skew_ms: u64) -> bool {
        self.material.is_access_usable(now_ms, refresh_skew_ms)
    }

    pub(super) fn with_refresh(&self, refreshed: TokenRefresh, now_ms: u64) -> Self {
        Self {
            material: refreshed.material.retaining_grants_from(&self.material),
            issued_at_ms: now_ms,
            generation: self.generation.saturating_add(1),
        }
    }

    pub(super) fn invalidate_at(&mut self, now_ms: u64) {
        self.material.expires_at_ms = Some(now_ms);
        self.issued_at_ms = now_ms;
        self.generation = self.generation.saturating_add(1);
    }
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("TokenSet");
        self.material.debug_fields(&mut debug);
        debug
            .field("issued_at_ms", &self.issued_at_ms)
            .field("generation", &self.generation)
            .finish()
    }
}

#[derive(Clone)]
pub struct TokenRefresh {
    material: TokenMaterial,
}

impl TokenRefresh {
    pub fn new(
        access_token: impl Into<String>,
        refresh_token: Option<String>,
        id_token: Option<String>,
        expires_at_ms: Option<u64>,
    ) -> Result<Self, &'static str> {
        Self::from_material(TokenMaterial {
            access_token: access_token.into(),
            refresh_token,
            id_token,
            expires_at_ms,
        })
    }

    pub(crate) fn from_material(material: TokenMaterial) -> Result<Self, &'static str> {
        Ok(Self {
            material: material
                .requiring_access()
                .ok_or("refreshed access token must not be empty")?,
        })
    }
}

impl fmt::Debug for TokenRefresh {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("TokenRefresh");
        self.material.debug_fields(&mut debug);
        debug.finish()
    }
}

#[cfg(test)]
mod tests {
    use crate::accounts::{TOKEN_REFRESH_SKEW_MS, access_token_is_usable};

    #[test]
    fn refresh_window_is_five_minutes() {
        assert_eq!(TOKEN_REFRESH_SKEW_MS, 300_000);
    }

    #[test]
    fn token_becomes_unusable_inside_refresh_window() {
        let now_ms = 1_000_000;
        let expires_at_ms = now_ms + TOKEN_REFRESH_SKEW_MS;

        assert!(!access_token_is_usable(
            Some(expires_at_ms),
            now_ms,
            TOKEN_REFRESH_SKEW_MS
        ));
        assert!(access_token_is_usable(
            Some(expires_at_ms + 1),
            now_ms,
            TOKEN_REFRESH_SKEW_MS
        ));
    }
}
