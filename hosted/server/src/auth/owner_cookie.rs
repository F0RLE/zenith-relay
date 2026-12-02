use super::{Admin, HeaderMap, SESSION, Token, browser, hmac, http};
use subtle::ConstantTimeEq;

pub(super) enum CookieError {
    Missing,
    Unconfigured,
}

/// An unverified browser credential. SQL still authorizes the owner session.
pub(super) struct OwnerCookie<'a> {
    pub(super) admin: &'a Admin,
    token: Token,
}

impl<'a> OwnerCookie<'a> {
    pub(super) fn read(
        state: &'a http::StateData,
        headers: &HeaderMap,
    ) -> Result<Self, CookieError> {
        let token = browser::cookie(headers, SESSION).ok_or(CookieError::Missing)?;
        let admin = state.auth.as_ref().ok_or(CookieError::Unconfigured)?;
        Ok(Self { admin, token })
    }

    pub(super) fn session_tag(&self) -> hmac::Tag {
        self.admin.session_tag(&self.token)
    }

    pub(super) fn csrf_token(&self) -> String {
        hex::encode(self.admin.csrf_tag(&self.token).as_ref())
    }

    pub(super) fn csrf_matches(&self, headers: &HeaderMap) -> bool {
        browser::one(headers, "x-relay-csrf")
            .and_then(browser::decode)
            .is_some_and(|proof| {
                bool::from(self.admin.csrf_tag(&self.token).as_ref().ct_eq(&*proof))
            })
    }
}

impl Admin {
    pub(super) fn session_tag(&self, token: &Token) -> hmac::Tag {
        self.tag(b"session-v1", token)
    }

    pub(super) fn csrf_tag(&self, token: &Token) -> hmac::Tag {
        self.tag(b"csrf-v1", token)
    }

    fn tag(&self, purpose: &[u8], token: &Token) -> hmac::Tag {
        let mut context = hmac::Context::with_key(&self.key);
        context.update(purpose);
        context.update(token.as_ref());
        context.sign()
    }
}
