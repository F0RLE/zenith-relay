use super::{
    partial_text,
    request_fixture::{Fixture, MODEL, ORIGIN},
};
use ring::digest::{SHA256, digest};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

pub(super) const SEAL: &[u8] = &[61; 32];

pub(super) struct Held {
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
            "SELECT * FROM relay_hosted.reserve_published_text($1,$2,$3,NULL,$4,$4,$5,1000,100,false,'responses',NULL,0::smallint)",
        )
        .bind(ORIGIN)
        .bind(key)
        .bind(digest(&SHA256, bearer.as_bytes()).as_ref())
        .bind(SEAL)
        .bind(model)
        .fetch_one(&f.worker)
        .await
        .unwrap();
        assert_eq!((state.as_str(), space), ("new", f.space));
        Self {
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

    pub(super) async fn quotes(&self, worker: &PgPool) -> Vec<(Uuid, i64, i64)> {
        sqlx::query_as(
            "SELECT (item->>'item')::uuid,(item->>'rate_revision')::bigint,(item->>'cost')::bigint
             FROM jsonb_array_elements(relay_hosted.request_text_candidates($1,$2,$3,$4,$5)->'items') item",
        ).bind(ORIGIN).bind(self.id).bind(self.attempt).bind(self.key).bind(SEAL).fetch_all(worker).await.unwrap()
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
            "SELECT relay_hosted.claim_text_candidate($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,1000,100,$12,$13)",
        ).bind(ORIGIN).bind(self.id).bind(self.attempt).bind(space).bind(self.key).bind(source).bind(self.model)
            .bind(self.epoch).bind(self.tariff).bind(self.amount).bind(SEAL).bind(item).bind(revision).fetch_one(db).await.unwrap()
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
