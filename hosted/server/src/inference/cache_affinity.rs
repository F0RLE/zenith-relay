//! Responses and Messages HTTP. The database derives the supplier and usage from
//! settled evidence, never from a client-supplied estimate.
use serde::Deserialize;
use sqlx::PgConnection;
use std::time::Duration;
use uuid::Uuid;

pub(super) type Key = [u8; 32];

#[derive(Clone, Copy)]
pub(super) struct Hint {
    pub key: Key,
    pub spillover_for: Option<Uuid>,
}

#[derive(Clone, Copy, Deserialize)]
pub(super) struct Warm {
    pub item: Uuid,
    pub rate_revision: i64,
    pub input_bytes: usize,
    pub input_tokens: u64,
    pub reads: u64,
    pub spare: Option<Uuid>,
    pub spare_revision: Option<i64>,
}

impl Warm {
    pub fn measured(self, input_bytes: usize) -> bool {
        (1..=self.input_tokens).contains(&self.reads) && self.input_bytes <= input_bytes
    }
}

impl Hint {
    pub async fn remember(self, connection: &mut PgConnection, rid: Uuid, aid: Uuid) -> bool {
        let write = sqlx::query_scalar("SELECT relay_hosted.remember_text_route($1,$2,$3,$4)")
            .bind(rid)
            .bind(aid)
            .bind(self.key.as_slice())
            .bind(self.spillover_for)
            .fetch_one(connection);
        matches!(
            tokio::time::timeout(Duration::from_millis(25), write).await,
            Ok(Ok(true))
        )
    }
}
