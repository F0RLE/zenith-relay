use super::request_fixture::Provider;
use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{patch, post},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

pub(super) const GEMINI: &str = "fixture-gemini";
pub(super) const TTL: i64 = 60;

#[derive(Default)]
pub(super) struct Supplier {
    cache: Mutex<BTreeMap<String, Value>>,
    pub(super) mutations: AtomicUsize,
    pub(super) lost: AtomicBool,
    pub(super) hold_create: AtomicBool,
    pub(super) create_received: tokio::sync::Notify,
    pub(super) release_create: tokio::sync::Notify,
}

impl Supplier {
    pub(super) fn assert_exists(&self, name: &str) {
        assert!(name.starts_with("cachedContents/supplier-"));
        assert!(self.cache.lock().unwrap().contains_key(name));
    }
}

pub(super) fn supplier_routes() -> Router<Arc<Provider>> {
    Router::new()
        .route("/v1beta/cachedContents", post(create))
        .route("/v1beta/cachedContents/{id}", patch(update).delete(remove))
}

pub(super) fn timestamp(t: OffsetDateTime) -> String {
    t.format(&Rfc3339).unwrap()
}

pub(super) fn assert_headers(h: &HeaderMap) {
    assert!(!h.contains_key("idempotency-key"));
    assert!(!h.contains_key("authorization"));
    assert_eq!(h["x-goog-api-key"], "fixture-supplier");
}

async fn create(State(s): State<Arc<Provider>>, h: HeaderMap, Json(body): Json<Value>) -> Response {
    assert_headers(&h);
    assert!(body.get("ttl").is_none() && body.get("name").is_none());
    assert_eq!(body["model"], format!("models/{GEMINI}"));
    s.gemini_cache.mutations.fetch_add(1, SeqCst);
    let name = format!("cachedContents/supplier-{}", Uuid::new_v4());
    let expires = OffsetDateTime::parse(body["expireTime"].as_str().unwrap(), &Rfc3339).unwrap();
    let at = timestamp(expires - time::Duration::seconds(TTL));
    let value = json!({"name":name,"model":body["model"],"createTime":at,"updateTime":at,
        "expireTime":body["expireTime"],"usageMetadata":{"totalTokenCount":5},
        "unexpectedSupplierField":"not public metadata"});
    s.gemini_cache
        .cache
        .lock()
        .unwrap()
        .insert(name, value.clone());
    if s.gemini_cache.hold_create.load(SeqCst) {
        s.gemini_cache.create_received.notify_one();
        s.gemini_cache.release_create.notified().await;
    }
    if s.gemini_cache.lost.load(SeqCst) {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    } else {
        Json(value).into_response()
    }
}

async fn update(
    State(s): State<Arc<Provider>>,
    Path(id): Path<String>,
    uri: axum::http::Uri,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_headers(&h);
    assert_eq!(uri.query(), Some("updateMask=expireTime"));
    assert!(body.get("ttl").is_none() && body.get("name").is_none());
    s.gemini_cache.mutations.fetch_add(1, SeqCst);
    let value = {
        let mut caches = s.gemini_cache.cache.lock().unwrap();
        let value = caches.get_mut(&format!("cachedContents/{id}")).unwrap();
        value["updateTime"] = json!(timestamp(OffsetDateTime::now_utc()));
        value["expireTime"] = body["expireTime"].clone();
        value.clone()
    };
    if s.gemini_cache.lost.load(SeqCst) {
        std::future::pending().await
    } else {
        Json(value).into_response()
    }
}

async fn remove(State(s): State<Arc<Provider>>, Path(id): Path<String>, req: Request) -> Response {
    assert_headers(req.headers());
    s.gemini_cache.mutations.fetch_add(1, SeqCst);
    assert!(
        s.gemini_cache
            .cache
            .lock()
            .unwrap()
            .remove(&format!("cachedContents/{id}"))
            .is_some()
    );
    Json(json!({})).into_response()
}
