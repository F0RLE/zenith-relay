use super::{LIFETIME, Result};
use sqlx::{PgConnection, PgPool, types::Json};
use webauthn_rs::prelude::{Passkey, Uuid};

#[derive(Clone, Copy)]
pub enum OwnerOperation {
    Setup,
    Install,
    Recover { installation: Uuid, operation: Uuid },
}

impl OwnerOperation {
    pub(super) fn page(self) -> &'static str {
        match self {
            Self::Setup | Self::Install => "/setup/owner",
            Self::Recover { .. } => "/setup/recovery",
        }
    }
}

pub(super) struct Target {
    installation: Uuid,
    installation_epoch: i64,
    pub(super) user: Uuid,
    deadline_ms: i64,
    recovery: Option<Recovery>,
}

struct Recovery {
    operation: Uuid,
    owner_epoch: i64,
    service_revision: i64,
}

type RecoveryContext = (i64, Uuid, i64, i64, i64, bool);

impl Target {
    // None means this recovery operation was already committed.
    pub(super) async fn load(
        pool: &PgPool,
        origin: &str,
        action: OwnerOperation,
    ) -> Result<Option<Self>> {
        match action {
            OwnerOperation::Setup | OwnerOperation::Install => {
                let (installation, installation_epoch, deadline_ms) = sqlx::query_as::<_, (Uuid, i64, i64)>(
                    "SELECT id, authorization_epoch, floor(extract(epoch FROM clock_timestamp())*1000)::bigint + $2
                     FROM relay_hosted.pending_owner WHERE public_origin=$1
                     AND has_function_privilege('relay_hosted.bind_first_owner(uuid,bigint,text,uuid,bytea,jsonb,bigint)','EXECUTE')
                     AND (NOT $3 OR has_function_privilege('relay_hosted.bind_first_owner_for_install(uuid,bigint,text,uuid,bytea,jsonb,bigint,bytea)','EXECUTE'))
                     AND NOT has_function_privilege('relay_hosted.complete_first_owner_login(text,bytea,bytea)','EXECUTE')
                     AND NOT has_function_privilege('relay_hosted.post_verified_payment(uuid,text,text,text,bigint)','EXECUTE')
                     AND NOT has_schema_privilege('relay_hosted','CREATE')",
                )
                .bind(origin)
                .bind(LIFETIME.as_millis() as i64)
                .bind(matches!(action, OwnerOperation::Install))
                .fetch_optional(pool)
                .await
                .map_err(|_| "local setup role required")?
                .ok_or("owner already provisioned or setup role unavailable")?;
                Ok(Some(Self {
                    installation,
                    installation_epoch,
                    user: Uuid::new_v4(),
                    deadline_ms,
                    recovery: None,
                }))
            }
            OwnerOperation::Recover {
                installation,
                operation,
            } => {
                if installation.is_nil() || operation.is_nil() {
                    return Err("owner recovery requires non-nil installation and operation IDs");
                }
                let (installation_epoch, user, owner_epoch, service_revision, deadline_ms, committed) =
                    sqlx::query_as::<_, RecoveryContext>(
                        "SELECT * FROM relay_hosted.owner_recovery_context($1,$2,$3)
                         WHERE has_function_privilege('relay_hosted.replace_owner_passkey(uuid,text,uuid,bigint,uuid,bigint,bigint,bytea,jsonb,bigint)','EXECUTE')
                         AND NOT has_function_privilege('relay_hosted.bind_first_owner(uuid,bigint,text,uuid,bytea,jsonb,bigint)','EXECUTE')
                         AND NOT has_function_privilege('relay_hosted.bind_first_owner_for_install(uuid,bigint,text,uuid,bytea,jsonb,bigint,bytea)','EXECUTE')
                         AND NOT has_function_privilege('relay_hosted.complete_first_owner_login(text,bytea,bytea)','EXECUTE')
                         AND NOT has_function_privilege('relay_hosted.read_admin_overview(text,bytea)','EXECUTE')
                          AND NOT has_function_privilege('relay_hosted.owner_session_window(text,bytea,boolean)','EXECUTE')
                         AND NOT has_function_privilege('relay_hosted.post_verified_payment(uuid,text,text,text,bigint)','EXECUTE')
                         AND NOT has_schema_privilege('relay_hosted','CREATE')",
                    )
                    .bind(installation)
                    .bind(origin)
                    .bind(operation)
                    .fetch_optional(pool)
                    .await
                    .map_err(|_| "local owner recovery role required")?
                    .ok_or("owner recovery unavailable for this installation or database role")?;
                Ok((!committed).then_some(Self {
                    installation,
                    installation_epoch,
                    user,
                    deadline_ms,
                    recovery: Some(Recovery {
                        operation,
                        owner_epoch,
                        service_revision,
                    }),
                }))
            }
        }
    }

    pub(super) async fn store(
        &self,
        tx: &mut PgConnection,
        origin: &str,
        key: &Passkey,
        proof: Option<&[u8]>,
    ) -> std::result::Result<bool, sqlx::Error> {
        if let Some(recovery) = &self.recovery {
            sqlx::query_scalar(
                "SELECT relay_hosted.replace_owner_passkey($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(self.installation)
            .bind(origin)
            .bind(recovery.operation)
            .bind(self.installation_epoch)
            .bind(self.user)
            .bind(recovery.owner_epoch)
            .bind(recovery.service_revision)
            .bind(key.cred_id().as_slice())
            .bind(Json(key))
            .bind(self.deadline_ms)
            .fetch_one(tx)
            .await
        } else if let Some(proof) = proof {
            sqlx::query_scalar(
                "SELECT relay_hosted.bind_first_owner_for_install($1,$2,$3,$4,$5,$6,$7,$8)",
            )
            .bind(self.installation)
            .bind(self.installation_epoch)
            .bind(origin)
            .bind(self.user)
            .bind(key.cred_id().as_slice())
            .bind(Json(key))
            .bind(self.deadline_ms)
            .bind(proof)
            .fetch_one(tx)
            .await
        } else {
            sqlx::query_scalar("SELECT relay_hosted.bind_first_owner($1,$2,$3,$4,$5,$6,$7)")
                .bind(self.installation)
                .bind(self.installation_epoch)
                .bind(origin)
                .bind(self.user)
                .bind(key.cred_id().as_slice())
                .bind(Json(key))
                .bind(self.deadline_ms)
                .fetch_one(tx)
                .await
        }
    }
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn setup_session_cannot_change_origin_skip_a_step_or_extend_the_deadline() {
    use crate::setup::{Ceremony, Config, Instant, State, Step, header, register, secret, start};
    use axum::{body::Body, http::StatusCode};
    use std::sync::{Arc, Mutex};

    let config = Config::parse(include_str!("../../config.example.toml")).unwrap();
    let token = secret();
    let origin = &config.server.public_origin;
    let state = Arc::new(Ceremony {
        auth: crate::auth::webauthn(&config).unwrap().unwrap(),
        db: PgPool::connect_lazy("postgresql://fixture@127.0.0.1/fixture").unwrap(),
        target: Target {
            installation: Uuid::new_v4(),
            installation_epoch: 1,
            user: Uuid::new_v4(),
            deadline_ms: 1,
            recovery: None,
        },
        sign_in: false,
        origin: origin.clone(),
        until: Instant::now() + LIFETIME,
        step: Mutex::new(Step::Start(token.clone())),
        completed: Mutex::new(None),
    });
    let request = |code: &str, site: &str| {
        axum::http::Request::post("/")
            .header(header::AUTHORIZATION, format!("Bearer {code}"))
            .header(header::ORIGIN, site)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap()
    };
    let init = |req| start(State(state.clone()), req);
    let enroll = |code: &str| register(State(state.clone()), request(code, origin));
    let denied = StatusCode::FORBIDDEN;
    assert_eq!(enroll(&token).await.status(), denied);
    let mut duplicate = request(&token, origin);
    duplicate
        .headers_mut()
        .append(header::ORIGIN, origin.parse().unwrap());
    assert_eq!(init(duplicate).await.status(), denied);
    assert_eq!(
        init(request(&token, "https://other.example"))
            .await
            .status(),
        denied
    );
    tokio::time::advance(LIFETIME - std::time::Duration::from_secs(1)).await;
    let response = init(request(&token, origin)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(init(request(&token, origin)).await.status(), denied);
    let body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let data: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let session = data["data"]["session"].as_str().unwrap();
    assert_eq!(session.len(), 64);
    assert!(state.step.lock().unwrap().matches(session, 1));
    assert_eq!(enroll(&token).await.status(), denied);
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    assert_eq!(enroll(session).await.status(), denied);
    assert!(matches!(*state.step.lock().unwrap(), Step::Register(..)));
}
