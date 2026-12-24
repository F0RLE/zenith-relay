use super::{
    Cluster, partial_text,
    request_fixture::{Fixture, MODEL},
};
use ring::digest::{SHA256, digest};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

pub(super) const SEAL: &[u8] = &[61; 32];

// Only the five operations used by Held on the pre-supply-set schemas.
// Applying today's full grant file here would require later overloads before
// the very upgrade under test. Apply it unchanged after migration instead.
pub(super) async fn install_pre_upgrade_worker(cluster: &Cluster, boot: &PgPool) {
    cluster.create_logins(boot, &["route_worker"]).await;
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA relay_hosted TO route_worker;
         GRANT EXECUTE ON FUNCTION
            relay_hosted.reserve_published_text(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,text,uuid,smallint),
            relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea),
            relay_hosted.claim_text_candidate(text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer,uuid,bigint),
            relay_hosted.capture_text_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,integer,bigint,jsonb),
            relay_hosted.reconcile_text_attempt(uuid,uuid,uuid,text) TO route_worker",
    )
    .execute(boot)
    .await
    .unwrap();
}

pub(super) struct Held {
    origin: String,
    pub(super) input_cap: i32,
    pub(super) id: Uuid,
    pub(super) attempt: Uuid,
    pub(super) key: Uuid,
    pub(super) epoch: i64,
    pub(super) amount: i64,
    pub(super) offer: Uuid,
    pub(super) tariff: i64,
    pub(super) model: &'static str,
}
impl Held {
    pub(super) async fn reserve(f: &Fixture, key: Uuid, bearer: &str) -> Self {
        Self::reserve_model(f, key, bearer, MODEL).await
    }

    pub(super) async fn reserve_model(
        f: &Fixture,
        key: Uuid,
        bearer: &str,
        model: &'static str,
    ) -> Self {
        Self::reserve_in(f, key, bearer, model, f.space).await
    }

    pub(super) async fn reserve_in(
        f: &Fixture,
        key: Uuid,
        bearer: &str,
        model: &'static str,
        workspace: Uuid,
    ) -> Self {
        Self::reserve_using(
            &f.worker, &f.admin, &f.origin, key, bearer, model, workspace,
        )
        .await
    }

    // An older schema can serve its own SQL contract but cannot start the
    // current HTTP binary. Upgrade tests exercise the same reservation here.
    pub(super) async fn reserve_using<'e>(
        worker: impl PgExecutor<'e>,
        admin: &PgPool,
        origin: &str,
        key: Uuid,
        bearer: &str,
        model: &'static str,
        workspace: Uuid,
    ) -> Self {
        Self::reserve_http(
            worker,
            admin,
            origin,
            (key, bearer),
            model,
            workspace,
            false,
        )
        .await
    }

    pub(super) async fn reserve_http<'e>(
        worker: impl PgExecutor<'e>,
        admin: &PgPool,
        origin: &str,
        (key, bearer): (Uuid, &str),
        model: &'static str,
        workspace: Uuid,
        streaming: bool,
    ) -> Self {
        let (state, id, attempt, space, epoch, amount, offer, tariff): (
            String,
            Uuid,
            Uuid,
            Uuid,
            i64,
            i64,
            Uuid,
            i64,
        ) = sqlx::query_as(
            "SELECT * FROM relay_hosted.reserve_published_text($1,$2,$3,NULL,$4,$4,$5,1000,100,$6,'responses',NULL,0::smallint)",
        )
        .bind(origin)
        .bind(key)
        .bind(digest(&SHA256, bearer.as_bytes()).as_ref())
        .bind(SEAL)
        .bind(model)
        .bind(streaming)
        .fetch_one(worker)
        .await
        .unwrap();
        assert_eq!((state.as_str(), space), ("new", workspace));
        // The claim binds the offer's ceiling, not the size of this input.
        let input_cap =
            sqlx::query_scalar("SELECT max_input_bytes FROM relay_hosted.text_offers WHERE id=$1")
                .bind(offer)
                .fetch_one(admin)
                .await
                .unwrap();
        Self {
            origin: origin.into(),
            input_cap,
            id,
            attempt,
            key,
            epoch,
            amount,
            offer,
            tariff,
            model,
        }
    }

    // Only the remaining heartbeat time depends on the time of the read.
    pub(super) async fn projection<'e>(&self, worker: impl PgExecutor<'e>) -> serde_json::Value {
        sqlx::query_scalar("SELECT relay_hosted.request_text_candidates($1,$2,$3,$4,$5)-'live_ms'")
            .bind(&self.origin)
            .bind(self.id)
            .bind(self.attempt)
            .bind(self.key)
            .bind(SEAL)
            .fetch_one(worker)
            .await
            .unwrap()
    }

    pub(super) async fn quotes<'e>(&self, worker: impl PgExecutor<'e>) -> Vec<(Uuid, i64, i64)> {
        sqlx::query_as(
            "SELECT (item->>'item')::uuid,(item->>'rate_revision')::bigint,(item->>'cost')::bigint
             FROM jsonb_array_elements(relay_hosted.request_text_candidates($1,$2,$3,$4,$5)->'items') item",
        ).bind(&self.origin).bind(self.id).bind(self.attempt).bind(self.key).bind(SEAL).fetch_all(worker).await.unwrap()
    }

    pub(super) async fn claim(&self, f: &Fixture, source: Uuid, item: Uuid, revision: i64) -> bool {
        self.claim_on(&f.worker, f.space, source, item, revision)
            .await
            == "claimed"
    }

    pub(super) async fn claim_on<'e>(
        &self,
        db: impl PgExecutor<'e>,
        space: Uuid,
        source: Uuid,
        item: Uuid,
        revision: i64,
    ) -> String {
        sqlx::query_scalar(
            "SELECT relay_hosted.claim_text_candidate($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,100,$13,$14)",
        ).bind(&self.origin).bind(self.id).bind(self.attempt).bind(space).bind(self.key).bind(source).bind(self.model)
            .bind(self.epoch).bind(self.tariff).bind(self.amount).bind(SEAL).bind(self.input_cap)
            .bind(item).bind(revision).fetch_one(db).await.unwrap()
    }

    pub(super) async fn claim_proxied_on<'e>(
        &self,
        db: impl PgExecutor<'e>,
        space: Uuid,
        source: Uuid,
        item: Uuid,
    ) -> String {
        sqlx::query_scalar(
            "SELECT relay_hosted.claim_proxied_text_candidate($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,100,$13,1,$14,3,3,NULL)",
        ).bind(&self.origin).bind(self.id).bind(self.attempt).bind(space).bind(self.key).bind(source).bind(self.model)
            .bind(self.epoch).bind(self.tariff).bind(self.amount).bind(SEAL).bind(self.input_cap)
            .bind(item).bind(&[7_u8;32][..]).fetch_one(db).await.unwrap()
    }

    pub(super) fn attempt(&self) -> partial_text::Attempt {
        partial_text::Attempt {
            offer: self.offer,
            request: self.id,
            id: self.attempt,
        }
    }

    pub(super) async fn finish(&self, worker: &PgPool, state: &str) -> String {
        let attempt = self.attempt();
        if state == "completed" {
            assert!(
                attempt
                    .capture(worker, state, [Some(1000), Some(0), Some(100)])
                    .await
            );
            return attempt.reconcile(worker, "deadline").await;
        }
        attempt.reconcile(worker, state).await
    }
}
