use super::*;
use std::{collections::HashMap, sync::Mutex};

// The ticket cookie is separate from the callback's Lax attempt cookie.
pub(super) const COOKIE: &str = "__Host-relay_customer_link";
const TICKET_LIFE: Duration = Duration::from_secs(60);
const MAX_TICKETS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Link,
    OwnerLink,
    Totp,
}

impl Action {
    pub(super) fn redirect(self, result: &str, confirmation: Option<Uuid>) -> Response {
        let (path, action, key, section) = match self {
            Self::Link => (
                "/app/profile",
                "login_link",
                "link_confirmation",
                "#security",
            ),
            Self::OwnerLink => ("/admin/profile", "login_link", "link_confirmation", ""),
            Self::Totp => ("/app/profile", "totp", "totp_confirmation", "#security"),
        };
        let proof = confirmation.map_or_else(String::new, |id| format!("&{key}={id}"));
        Redirect::to(&format!("{path}?{action}={result}{proof}{section}")).into_response()
    }
}

#[derive(Default)]
pub(super) struct Confirmations(Mutex<HashMap<[u8; 32], Ticket>>);

pub(super) struct Ticket {
    action: Action,
    session: hmac::Tag,
    confirmation: Uuid,
    pub method: ProofMethod,
    pub context: LoginContext,
    pub fence: Fence,
    pub proof: VerifiedProof,
}

impl Ticket {
    fn matches(&self, action: Action, session: &hmac::Tag, id: Uuid) -> bool {
        self.confirmation == id
            && self.action == action
            && self.fence.live_at(Instant::now())
            && bool::from(self.session.as_ref().ct_eq(session.as_ref()))
    }
}

impl Confirmations {
    pub(super) fn verified(
        &self,
        action: Action,
        session: hmac::Tag,
        method: ProofMethod,
        context: LoginContext,
        mut fence: Fence,
        proof: VerifiedProof,
    ) -> Response {
        let Some(token) = browser::random() else {
            return action.redirect("unavailable", None);
        };
        let now = Instant::now();
        let mut entries = self.0.lock().unwrap();
        entries.retain(|_, ticket| ticket.fence.live_at(now));
        fence.until = fence.until.min(now + TICKET_LIFE);
        if entries.len() >= MAX_TICKETS || !fence.live_at(now) {
            return action.redirect("unavailable", None);
        }
        let confirmation = Uuid::new_v4();
        entries.insert(
            *token,
            Ticket {
                action,
                session,
                confirmation,
                method,
                context,
                fence,
                proof,
            },
        );
        let mut response = action.redirect("finish", Some(confirmation));
        browser::set(
            &mut response,
            COOKIE,
            Some(&token),
            TICKET_LIFE.as_secs() as u32,
        );
        response
    }

    pub(super) fn clear(&self, headers: &HeaderMap, response: &mut Response) {
        if let Some(token) = browser::cookie(headers, COOKIE) {
            self.0.lock().unwrap().remove(&*token);
            browser::set(response, COOKIE, None, 0);
        }
    }

    pub(super) fn pending_method(
        &self,
        action: Action,
        headers: &HeaderMap,
        session: &hmac::Tag,
        id: Uuid,
    ) -> Option<&'static str> {
        let token = browser::cookie(headers, COOKIE)?;
        self.0
            .lock()
            .unwrap()
            .get(&*token)
            .filter(|ticket| ticket.matches(action, session, id))
            .map(|ticket| ticket.method.name())
    }

    pub(super) fn take(
        &self,
        headers: &HeaderMap,
        action: Action,
        session: &hmac::Tag,
        id: Uuid,
    ) -> Option<Ticket> {
        let token = browser::cookie(headers, COOKIE)?;
        let mut entries = self.0.lock().unwrap();
        if !entries
            .get(&*token)
            .is_some_and(|ticket| ticket.matches(action, session, id))
        {
            return None;
        }
        entries.remove(&*token)
    }
}
