mod catalog_order_cases;
#[cfg(feature = "codex-tests")]
mod codex_retry_cases;
mod customer_access_cases;
mod device_observation_cases;
mod diagnostic_capture_cases;
#[cfg(feature = "caddy-tests")]
mod edge_proxy_cases;
mod health_probe_cases;
mod image_generation_cases;
mod key_activity_cases;
mod key_pause_cases;
mod landing_activity_cases;
mod ledger_archive_cases;
mod model_monitor_cases;
mod model_publication_cases;
mod model_publication_plan_cases;
mod model_status_cases;
mod model_suspension_cases;
mod native_text_cases;
mod owner_overview_cases;
mod owner_usage_cases;
mod proxy_capacity_cases;
mod public_models_cases;
mod purchase_limit_race;
mod read_capacity_cases;
mod recovery_queue_cases;
mod refund_race;
mod remote_worker_cases;
mod request_diagnostic_cases;
mod responses_cache_affinity;
mod restore_cases;
mod routing_cases;
mod routing_histograms;
mod server_dispatch_cases;
mod source_generation_cases;
#[cfg(feature = "statement-metrics-tests")]
mod statement_metrics;
mod supplier_tariff_cases;
mod supply_confirmation_race;
mod text_cache_cases;
mod text_late_cases;
mod text_stream_cases;
mod text_supply_cases;
mod text_terminal_cases;
mod text_websocket_cases;
mod usage_report_cases;
mod web_source_session_cases;
mod worker_metrics_cases;
mod workspace_dispatch_cases;

#[cfg(feature = "caddy-tests")]
#[path = "../support/caddy.rs"]
mod caddy;
#[path = "../support/customer_reader.rs"]
mod customer_reader;
#[path = "../support/gemini_cache_fixture.rs"]
mod gemini_cache_fixture;
#[path = "../support/held_request.rs"]
mod held_request;
#[path = "../support/partial_text.rs"]
mod partial_text;
#[allow(dead_code)]
#[path = "../support/payment_fixture.rs"]
mod payment;
#[cfg(any(feature = "openai-sdk-tests", feature = "native-sdk-tests"))]
#[path = "../support/python_sdk.rs"]
mod python_sdk;
#[path = "../support/request_fixture.rs"]
mod request_fixture;
#[path = "../support/socket_bytes.rs"]
mod socket_bytes;
#[allow(dead_code)]
#[path = "../support/mod.rs"]
mod support;
#[path = "../support/text_claim_fixture.rs"]
mod text_claim_fixture;
#[path = "../support/text_fixture_store.rs"]
mod text_fixture_store;
#[path = "../support/text_stream_fixture.rs"]
mod text_stream_fixture;
#[path = "../support/websocket_fixture.rs"]
mod websocket_fixture;

use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::post,
};
use held_request::{Held, SEAL};
use request_fixture::*;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use sqlx::{PgExecutor, PgPool};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use support::Cluster;
#[cfg(feature = "caddy-tests")]
use support::{Process, bundle, fixture_files};
use text_claim_fixture::{lock_source, wait_for_worker, wait_for_workers};
use text_fixture_store::publish_at;
use uuid::Uuid;
use zenith_relay_hosted::{
    config::Config,
    db, inference,
    outbound::OutboundPolicy,
    payments::reconcile_paid,
    vault::{Purpose, Vault},
};
