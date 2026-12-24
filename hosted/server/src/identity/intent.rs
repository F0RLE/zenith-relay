use axum::response::{IntoResponse, Redirect, Response};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LoginTarget {
    #[default]
    Overview,
    Keys,
}

impl LoginTarget {
    pub(super) fn cabinet(self) -> &'static str {
        match self {
            Self::Overview => "/app/overview",
            Self::Keys => "/app/keys",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct LoginIntent {
    pub(super) invite: Option<Uuid>,
    pub(super) target: LoginTarget,
}

impl LoginIntent {
    pub(super) fn redirect(self, review_only: bool, fragment: &str) -> Response {
        let mut path = String::from("/login");
        let mut delimiter = '?';
        let mut query = |part: &str| {
            path.push(delimiter);
            path.push_str(part);
            delimiter = '&';
        };
        if review_only {
            query("review=1");
        } else {
            if let Some(invite) = self.invite {
                query(&format!("ref={invite}"));
            }
            if self.target == LoginTarget::Keys {
                query("next=keys");
            }
        }
        path.push('#');
        path.push_str(fragment);
        Redirect::to(&path).into_response()
    }
}

pub(super) fn login_query(query: Option<&str>) -> Option<(LoginIntent, bool)> {
    let mut intent = LoginIntent::default();
    let Some(query) = query else {
        return Some((intent, false));
    };
    if query == "purpose=review" {
        return Some((intent, true));
    }
    let mut legacy_register = false;
    for part in query.split('&') {
        match part {
            "purpose=register" if !legacy_register => legacy_register = true,
            "next=keys" if intent.target == LoginTarget::Overview => {
                intent.target = LoginTarget::Keys
            }
            _ if intent.invite.is_none() => {
                let code = part.strip_prefix("ref=")?;
                let id = Uuid::parse_str(code).ok()?;
                if id.hyphenated().to_string() != code {
                    return None;
                }
                intent.invite = Some(id);
            }
            _ => return None,
        }
    }
    Some((intent, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header;

    #[test]
    fn invitation_and_destination_survive_sign_in_redirects() {
        let code = Uuid::new_v4();
        let query = format!("ref={code}&next=keys");
        let (intent, review_only) = login_query(Some(&query)).unwrap();
        assert!(!review_only);
        assert_eq!(
            intent,
            LoginIntent {
                invite: Some(code),
                target: LoginTarget::Keys
            }
        );
        assert_eq!(intent.target.cabinet(), "/app/keys");
        assert_eq!(
            intent.redirect(false, "registration-closed").headers()[header::LOCATION],
            format!("/login?{query}#registration-closed")
        );
        assert_eq!(
            login_query(Some(&format!("purpose=register&{query}"))),
            Some((intent, false))
        );
        let (sign_in, review_only) = login_query(Some(&format!("ref={code}"))).unwrap();
        assert!(!review_only);
        assert_eq!(sign_in.invite, Some(code));
        assert_eq!(sign_in.target.cabinet(), "/app/overview");
        assert_eq!(login_query(None), Some((LoginIntent::default(), false)));
        assert_eq!(
            login_query(Some("purpose=review")),
            Some((LoginIntent::default(), true))
        );
    }

    #[test]
    fn only_an_invite_reference_and_fixed_destination_can_accompany_sign_in() {
        let code = Uuid::new_v4();
        for invalid in [
            "",
            "code=manual",
            "ref=wrong",
            "next=https://example.org",
            "next=/app/keys",
            "next=keys&next=keys",
            "purpose=review&next=keys",
            "purpose=register&purpose=link",
            "purpose=register&purpose=register",
            &format!("ref={code}&purpose=review"),
            &format!("ref={code}&ref={code}"),
        ] {
            assert_eq!(login_query(Some(invalid)), None, "{invalid}");
        }
    }
}
