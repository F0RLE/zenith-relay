use super::*;
use std::path::Path;

impl Customer {
    pub async fn release_local_binding(
        pool: &sqlx::PgPool,
        origin: &str,
    ) -> Result<(), &'static str> {
        sqlx::query("SELECT relay_hosted.release_local_customer_binding($1)")
            .bind(origin)
            .execute(pool)
            .await
            .map_err(|_| "local customer binding unavailable")?;
        Ok(())
    }

    pub fn configured_local(
        c: &Config,
        dist: Option<&Path>,
        sessions: Option<&BrowserSessionKeys>,
    ) -> Result<Self, &'static str> {
        let origin = &c.server.public_origin;
        if !c.server.bind.ip().is_loopback() || !crate::auth::local_accounts::local_origin(origin) {
            return Err("local cabinet requires a loopback listener and a localhost HTTPS origin");
        }
        let key = digest_key(dist)?;
        let digest = hmac::Key::new(hmac::HMAC_SHA256, key.as_ref());
        let realm = Realm {
            id: Uuid::from_u128(0xc12fd47b_c0df_4028_b529_3c06a6c63e62),
            issuer: format!("{origin}/identity/local-customer"),
            client_id: "relay-local-customer".into(),
            binding: oidc::tag(&digest, &[b"local-customer-realm-v1", origin.as_bytes()]),
        };
        let mut customer = Self::new(realm, Vec::new(), &key, sessions)?;
        customer.referral_payouts = c.referral_payouts.clone();
        customer.local_subject = Some(oidc::tag(
            &digest,
            &[b"local-customer-subject-v1", customer.binding()],
        ));
        Ok(customer)
    }

    pub(crate) async fn open_local(
        &self,
        s: &http::StateData,
        owner: &hmac::Tag,
        headers: &HeaderMap,
    ) -> Response {
        let Some(subject) = &self.local_subject else {
            return http::not_found().await;
        };
        let Some(token) = browser::random() else {
            return unavailable();
        };
        let session = self.tag(b"customer-session-v1", &token);
        let challenge = self.totp_challenge_tag(&token);
        let result: Result<Option<String>, _> =
            sqlx::query_scalar("SELECT relay_hosted.open_local_customer($1,$2,$3,$4,$5,$6,$7,$8)")
                .bind(&s.origin)
                .bind(owner.as_ref())
                .bind(self.provider_id())
                .bind(self.binding())
                .bind(subject.as_slice())
                .bind(session.as_ref())
                .bind(self.browser_instance)
                .bind(challenge.as_ref())
                .fetch_one(&s.pool)
                .await;
        match result {
            Ok(Some(kind)) if kind == "signed_in" => {
                SessionDevice::read(headers)
                    .record(&s.pool, &session, false)
                    .await;
                let mut response = http::success(json!({"totp":false}));
                browser::set(&mut response, SESSION, Some(&token), 8 * 3600);
                response
            }
            Ok(Some(kind)) if kind == "totp" => {
                let mut response = http::success(json!({"totp":true}));
                browser::set(&mut response, SESSION, None, 0);
                browser::set(&mut response, totp::CHALLENGE, Some(&token), 180);
                response
            }
            Ok(_) => denied(),
            Err(_) => unavailable(),
        }
    }
}
