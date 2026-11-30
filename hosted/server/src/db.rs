mod control;
mod customer_access;
mod reference_publishers;

use crate::config::Config;
pub use customer_access::{export_customer_access, restore_customer_access};
pub use reference_publishers::import_catalog_publishers;
use sqlx::{
    ConnectOptions, FromRow, PgExecutor, PgPool, Postgres,
    migrate::{Migrate, Migrator},
    postgres::{PgArguments, PgConnectOptions, PgPoolOptions, PgRow},
    query::QueryScalar,
};
use std::time::Duration;
use uuid::Uuid;

fn migrations() -> Migrator {
    let mut m = sqlx::migrate!("./migrations");
    m.create_schema("relay_hosted");
    m.dangerous_set_table_name("relay_hosted._sqlx_migrations");
    m
}

static EXPECTED: std::sync::LazyLock<(Vec<i64>, Vec<Vec<u8>>)> = std::sync::LazyLock::new(|| {
    migrations()
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .map(|m| (m.version, m.checksum.to_vec()))
        .unzip()
});

pub(crate) fn schema_version() -> i64 {
    *EXPECTED.0.last().expect("embedded migrations")
}

#[derive(Debug, PartialEq, Eq)]
pub struct UpgradePlan {
    pub installed: i64,
    pub target: i64,
    pub pending: Vec<i64>,
}

pub async fn upgrade_plan(pool: &PgPool, origin: &str) -> Result<UpgradePlan, &'static str> {
    const UNAVAILABLE: &str = "cannot read installation migration history";
    let mut tx = pool.begin().await.map_err(|_| UNAVAILABLE)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(|_| UNAVAILABLE)?;
    let matches: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM relay_hosted.closed_installation WHERE public_origin=$1)",
    )
    .bind(origin)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| UNAVAILABLE)?;
    if !matches {
        return Err("incompatible installation or public origin");
    }
    let rows: Vec<(i64, bool, Vec<u8>)> = sqlx::query_as(
        "SELECT version,success,checksum FROM relay_hosted._sqlx_migrations ORDER BY version LIMIT $1",
    )
    .bind((EXPECTED.0.len() + 1) as i64)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| UNAVAILABLE)?;
    tx.commit().await.map_err(|_| UNAVAILABLE)?;

    let installed = rows.last().ok_or("migration history is empty")?.0;
    let target = *EXPECTED.0.last().ok_or("no embedded migrations")?;
    if installed > target {
        return Err("database schema is newer than this binary");
    }
    if rows.iter().any(|(_, success, _)| !success) {
        return Err("migration history contains a failed migration");
    }
    // Only a contiguous prefix of this binary's exact history is upgradeable.
    if rows.len() > EXPECTED.0.len()
        || rows
            .iter()
            .zip(EXPECTED.0.iter().zip(&EXPECTED.1))
            .any(|((v, _, digest), (expected, checksum))| v != expected || digest != checksum)
    {
        return Err("migration history does not match this binary");
    }
    Ok(UpgradePlan {
        installed,
        target,
        pending: EXPECTED.0[rows.len()..].to_vec(),
    })
}

pub async fn connect(c: &Config, dsn: &str) -> Result<PgPool, &'static str> {
    let db = &c.database;
    let options = dsn
        .parse::<PgConnectOptions>()
        .map_err(|_| "invalid database connection settings")?
        .disable_statement_logging()
        .options([
            ("search_path", "pg_catalog".to_owned()),
            // A dispatch recheck must see policy changes committed while it waited for a lock.
            ("default_transaction_isolation", "read committed".to_owned()),
            ("lock_timeout", db.lock_timeout_ms.to_string()),
            ("statement_timeout", db.statement_timeout_ms.to_string()),
        ]);
    PgPoolOptions::new()
        .max_connections(db.max_connections)
        .acquire_timeout(Duration::from_millis(db.connect_timeout_ms))
        .connect_with(options)
        .await
        .map_err(|_| "database unavailable")
}

pub async fn migrate(pool: &PgPool, origin: &str) -> Result<(), &'static str> {
    let mut connection = pool.acquire().await.map_err(|_| "database unavailable")?;
    // SQLx's migration lock is session-scoped. Close even on failure or cancellation.
    connection.close_on_drop();
    lock_migrations(&mut connection).await?;
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('relay_hosted.installations') IS NOT NULL",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(|_| "cannot inspect installation")?;
    if exists && !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM relay_hosted.installations WHERE singleton AND public_origin=$1)",
    ).bind(origin).fetch_one(&mut *connection).await.map_err(|_| "cannot inspect existing installation")? {
        return Err("installation origin mismatch");
    }
    sqlx::query("SELECT set_config('relay_hosted.initial_public_origin', $1, false)")
        .bind(origin)
        .execute(&mut *connection)
        .await
        .map_err(|_| "cannot initialize installation")?;
    let mut migrator = migrations();
    migrator
        .set_locking(false)
        .run(&mut *connection)
        .await
        .map_err(|_| "migration failed")?;
    installation_schema(&mut *connection, origin)
        .await
        .map(|_| ())
}

async fn lock_migrations(connection: &mut sqlx::PgConnection) -> Result<(), &'static str> {
    const SETTINGS: &str = "cannot configure migration lock wait";
    let (lock, statement): (String, String) = sqlx::query_as(
        "SELECT current_setting('lock_timeout'), current_setting('statement_timeout')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(|_| SETTINGS)?;
    sqlx::query(
        "SELECT set_config('lock_timeout','0',false), set_config('statement_timeout','60s',false)",
    )
    .execute(&mut *connection)
    .await
    .map_err(|_| SETTINGS)?;
    connection
        .lock()
        .await
        .map_err(|_| "cannot lock migrations")?;
    sqlx::query(
        "SELECT set_config('lock_timeout',$1,false), set_config('statement_timeout',$2,false)",
    )
    .bind(lock)
    .bind(statement)
    .execute(&mut *connection)
    .await
    .map_err(|_| SETTINGS)?;
    Ok(())
}

/// Requires the migration owner's credential and an offline, isolated restore.
/// An acknowledged operation can be retried without another epoch change.
pub async fn fence_restore(
    pool: &PgPool,
    origin: &str,
    installation: Uuid,
    operation: Uuid,
) -> Result<(), &'static str> {
    const FAILED: &str = "could not fence restored installation";
    if installation.is_nil() || operation.is_nil() {
        return Err("restore fence requires non-nil installation and operation IDs");
    }
    let mut tx = pool.begin().await.map_err(|_| FAILED)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await
        .map_err(|_| FAILED)?;
    installation_schema(&mut *tx, origin).await?;
    let prior: Option<Uuid> = sqlx::query_scalar(
        "SELECT s.restore_operation
         FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
         WHERE i.singleton AND i.id=$1 AND i.public_origin=$2 FOR UPDATE OF s,i",
    )
    .bind(installation)
    .bind(origin)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| FAILED)?
    .ok_or("restore installation ID does not match")?;
    match prior {
        Some(prior) if prior != operation => {
            return Err("restore already fenced under another operation");
        }
        Some(_) => (),
        None => {
            sqlx::query(
                "UPDATE relay_hosted.service_control SET mode='maintenance',qualification_scope_ref=NULL,
                 revision=revision+1,admission_epoch=admission_epoch+1,restore_operation=$2,
                 changed_at=clock_timestamp() WHERE installation_id=$1",
            )
            .bind(installation)
            .bind(operation)
            .execute(&mut *tx)
            .await
            .map_err(|_| FAILED)?;
            sqlx::query("UPDATE relay_hosted.installations SET authorization_epoch=authorization_epoch+1 WHERE id=$1")
                .bind(installation)
                .execute(&mut *tx)
                .await
                .map_err(|_| FAILED)?;
        }
    }
    tx.commit().await.map_err(|_| FAILED)
}

pub async fn check_runtime(pool: &PgPool, origin: &str) -> Result<(), &'static str> {
    let privileged = sqlx::query_scalar::<_, bool>(
        "SELECT has_schema_privilege('relay_hosted','CREATE') OR has_database_privilege(current_database(),'CREATE') OR
            has_function_privilege('relay_hosted.bind_first_owner(uuid,bigint,text,uuid,bytea,jsonb,bigint)', 'EXECUTE') OR
            has_function_privilege('relay_hosted.bind_first_owner_for_install(uuid,bigint,text,uuid,bytea,jsonb,bigint,bytea)', 'EXECUTE') OR
            has_function_privilege('relay_hosted.post_verified_payment(uuid,text,text,text,bigint)', 'EXECUTE') OR
            has_function_privilege('relay_hosted.key_authority(text,uuid,bytea,bytea,boolean)', 'EXECUTE') OR
            has_function_privilege('relay_hosted.qualified_key_workspace(text,uuid,bytea)', 'EXECUTE') OR
            EXISTS (SELECT FROM pg_proc WHERE pronamespace='relay_hosted'::regnamespace
                AND proname IN ('owner_recovery_context','replace_owner_passkey','desktop_pool_capacity',
                    'lock_owner_authentication','advance_owner_login_passkey','insert_owner_session','reset_owner_totp_after_recovery',
                    'owner_session_source','insert_owner_browser_session','reset_owner_identity_after_recovery',
                    'connection_page','device_read_context','text_offer_config','reserve_text','claim_text','reserve_published_text','claim_published_text','key_text_models','record_text_check','text_check_step','text_check_scope','finish_text','due_text','key_text_status','close_text','lock_text_authority','record_request_journal',
                    'source_copy_access','finish_source_copy','source_copy_route','web_source_access','finish_web_source',
                    'take_web_model_check','step_web_model_check','finish_web_model_check',
                    'project_text_purchase','text_price_inputs','publish_model_suspension',
                    'trim_model_notices','publish_plan_notice','fence_open_text_publication_plan',
                    'lock_model_publication_plan','model_publication_due','model_notice_fields',
                    'request_text_candidates','claim_text_candidate','record_text_cooldown','text_inventory_fenced','text_offer_supply',
                    'text_dispatch_rank','text_dispatch_preceded',
                    'text_tariff_keys','text_supply_lock_key','lock_subscription_capacity','pin_text_supply_policy',
                    'current_text_supply_policy','text_offer_has_subscription','text_subscription_exhaustion',
                    'text_backup_budgeted','text_request_api_supply',
                    'text_source_state','text_source_in_flight','text_cost_bound','fence_text_route','text_compatible_supply','text_basis_supply',
                    'text_final_value','value_text_purchase','record_late_text_usage','post_text_credit',
                    'capture_text_terminal','reconcile_text_attempt','capture_text_stream_usage','text_stream_check',
                    'reserve_gemini_continuation','capture_gemini_continuation_terminal','purge_gemini_continuations','key_text_repeat',
                    'reserve_message_thread','capture_message_thread_terminal','reject_message_thread','purge_message_threads',
                    'key_text_count_route','text_count_supply',
                    'usage_receipt','save_usage_report','usage_report_rows','usage_report_metrics','usage_report_keys','overview_activity',
                    'usage_report_utc','usage_report_payload','customer_catalog_listings','model_status_snapshot','own_active_customer_sessions',
                    'model_monitor_targets','attest_model_status',
                    'model_display_rows','model_display_view','current_text_pool_rotation','text_pool_rotation_view','pin_text_pool_rotation',
                    'trim_model_notices','publish_plan_notice','fence_open_text_publication_plan','lock_model_publication_plan',
                    'model_publication_due','model_notice_fields',
                    'customer_access_state','apply_customer_access_change','lock_text_customer','replay_customer_access',
                    'customer_access_scope','customer_effects_open',
                    'attribute_customer_referral','referral_share','lock_referral_account','referral_posted_payments',
                    'referral_level','referral_volume','referral_welcome_amount','referral_api_lines',
                    'post_referral_api_entry','recover_referral_api_credit','credit_referral_api','sync_referral_welcome',
                    'record_referral_journal','referral_totals','referral_payout_summary','next_referral_payout',
                    'record_referral_payment_evidence','customer_request_history','quote_checkout_terms',
                    'take_customer_totp_budget','customer_totp_account','customer_totp_login_authority',
                    'claim_checkout_invoice','checkout_invoice_for_lookup','record_checkout_invoice','checkout_summary','local_checkout',
                    'register_checkout_profile','checkout_draft_methods','valid_checkout_draft','publish_checkout',
                    'lock_owner_payment_session','confirm_owner_payment','confirm_owner_legacy_passkey','owner_action_id','owner_recent_proof_until',
                    'lock_supply_signer','change_text_rule_internal','source_in_pool','source_serving_view',
                    'claim_payment_refund','pending_refund_lookups','refund_for_lookup','observe_payment_refund',
                    'refund_lines','record_refund_journal','refund_summary','refundable_credit','platform_usage_overview',
                    'owner_usage_session','owner_request_issues','record_request_diagnostic',
                    'request_diagnostic_payload','request_diagnostic_matches','customer_request_diagnostic',
                    'capture_target','append_capture_milestone','lock_capture_owner','capture_stop_condition',
                    'close_diagnostic_capture','capture_millis','capture_summary',
                    'observe_operation','operation_conditions','observe_reconciliation','monitor_text_settlement')
                AND has_function_privilege(oid,'EXECUTE')) OR
            EXISTS (SELECT 1 FROM pg_proc WHERE pronamespace = 'relay_hosted'::regnamespace
                AND proname IN ('owner_login_context','owner_verifier','complete_owner_passkey_login','complete_first_owner_login','read_admin_overview','owner_usage_overview','end_admin_session',
                    'owner_session_active','owner_action_context','issue_owner_action',
                    'owner_totp_settings','claim_owner_totp_check','finish_owner_totp_login','change_owner_totp',
                    'owner_identity_login_context','owner_identity_links_for_session','complete_owner_identity_login','change_owner_identity_link',
                    'owner_request_page','owner_request_detail','prune_request_diagnostics',
                    'owner_pool_activity','owner_pool_rotation','change_pool_rotation','owner_model_display_order','change_model_display_order',
                    'owner_model_publications','change_model_publication_plan','publish_text_price_batch','due_model_publications','apply_model_publication',
                    'owner_text_tariff_templates','change_text_tariff_template','owner_text_supply','change_text_supply_policy',
                    'owner_operations_status','owner_operations_events','owner_readiness_facts',
                    'owner_diagnostic_captures','start_diagnostic_capture','stop_diagnostic_capture',
                    'sweep_diagnostic_capture','prune_diagnostic_captures','prune_capture_events','reset_owner_browser_sessions',
                    'customer_binding_matches','customer_login_context','finish_customer_login','customer_account','end_customer_session','owner_service_view','transition_customer_scope',
                    'read_customer_sessions','revoke_customer_session','owner_customer_case','change_customer_access',
                    'read_customer_referrals','redeem_customer_referral',
                    'owner_referrals','change_owner_referrals','customer_totp_status','prepare_customer_totp','claim_customer_totp_change',
                    'apply_customer_totp_change','claim_customer_totp_login','complete_customer_totp_login',
                    'read_customer_keys','issue_customer_key','revoke_customer_key','set_customer_key_paused',
                    'customer_history','owner_text_rules','change_text_rule','owner_text_price_inputs','customer_text_models','public_text_models','public_landing_activity','owner_connections','change_source_serving',
                    'owner_devices','change_device','device_connections','device_access','device_overview','device_overview_metrics','device_overview_series','device_usage','review_source_copy','cancel_source_copy','approve_web_source','web_source_receipt',
                    'approve_web_model_check','owner_web_model_check','prune_web_source_intakes',
                    'owner_purchase_limit','change_purchase_limit',
                    'start_usage_report','read_usage_report','prune_usage_reports','customer_model_status',
                    'prune_model_status_completions','prune_model_status_observations',
                    'owner_service_notices','change_service_notice','customer_service_notices','read_service_notices','prune_service_notices',
                    'customer_checkout_methods','quote_checkout','confirm_checkout','customer_checkout_history','prune_checkout_quotes',
                    'owner_checkout_builder','change_checkout_builder',
                    'customer_wallet','customer_account_snapshot','set_customer_display_name',
                    'request_payment_refund','owner_refund_cases','review_payment_refund')
                AND NOT has_function_privilege(oid, 'EXECUTE')) OR
            EXISTS (SELECT 1 FROM pg_class WHERE relnamespace = 'relay_hosted'::regnamespace
            AND relkind IN ('r','v') AND (
                has_table_privilege(oid, 'DELETE, TRUNCATE, TRIGGER') OR
                has_any_column_privilege(oid, 'INSERT, UPDATE, REFERENCES') OR
                (relname NOT IN ('_sqlx_migrations','closed_installation') AND has_any_column_privilege(oid, 'SELECT'))
            ))",
    )
    .fetch_one(pool)
    .await
    .map_err(|_| "cannot verify runtime database role")?;
    if privileged {
        return Err("serve requires the scoped runtime database grants");
    }
    closed_setup(pool, origin).await
}

pub async fn prune_usage_reports(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT relay_hosted.prune_usage_reports()")
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn prune_service_notices(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT relay_hosted.prune_service_notices()")
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn prune_request_diagnostics(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT relay_hosted.prune_request_diagnostics()")
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn prune_checkout_quotes(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT relay_hosted.prune_checkout_quotes()")
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn prune_checkout_resume_checks(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT relay_hosted.prune_checkout_resume_checks()")
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallationError {
    Unavailable,
    Incompatible,
    RestoreFenced,
}

impl InstallationError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "installation unavailable",
            Self::Incompatible => "incompatible installation or public origin",
            Self::RestoreFenced => "installation restore is fenced",
        }
    }
}

pub async fn check_installation(pool: &PgPool, origin: &str) -> Result<(), InstallationError> {
    if read_installation_schema(pool, origin).await? {
        Err(InstallationError::RestoreFenced)
    } else {
        Ok(())
    }
}

pub async fn closed_setup(pool: &PgPool, origin: &str) -> Result<(), &'static str> {
    check_installation(pool, origin)
        .await
        .map_err(InstallationError::message)
}

pub(crate) async fn storage_ready(pool: &PgPool, origin: &str) -> bool {
    let Ok(mut connection) = pool.acquire().await else {
        return false;
    };
    matches!(
        sqlx::query_scalar::<_, bool>("SELECT current_setting('transaction_read_only') = 'off'")
            .fetch_one(&mut *connection)
            .await,
        Ok(true)
    ) && matches!(
        installation_schema(&mut *connection, origin).await,
        Ok(false)
    )
}

macro_rules! current_installation_query {
    (closed $select:literal) => {
        $crate::db::current_installation_query!($select, " AND NOT i.restore_pending")
    };
    ($select:literal $(, $condition:literal)?) => {
        concat!(
            "SELECT ", $select, " FROM relay_hosted.closed_installation i WHERE i.public_origin=$1
            AND NOT EXISTS (
                SELECT 1 FROM relay_hosted._sqlx_migrations m
                FULL JOIN unnest($2::bigint[], $3::bytea[]) e(version, checksum) USING (version)
                WHERE e.version IS NULL OR m.version IS NULL OR NOT m.success OR m.checksum <> e.checksum
            )",
            $($condition)?
        )
    };
}
pub(crate) use current_installation_query;

// Installation queries reserve $1 for the origin and $2/$3 for migration history.
pub(crate) fn installation_scalar<'q, T>(
    origin: &'q str,
    statement: &'static str,
) -> QueryScalar<'q, Postgres, T, PgArguments>
where
    (T,): for<'r> FromRow<'r, PgRow>,
{
    sqlx::query_scalar(statement)
        .bind(origin)
        .bind(&EXPECTED.0)
        .bind(&EXPECTED.1)
}

pub(crate) async fn installation_schema<'e>(
    executor: impl PgExecutor<'e>,
    origin: &str,
) -> Result<bool, &'static str> {
    read_installation_schema(executor, origin)
        .await
        .map_err(InstallationError::message)
}

async fn read_installation_schema<'e>(
    executor: impl PgExecutor<'e>,
    origin: &str,
) -> Result<bool, InstallationError> {
    installation_scalar(origin, current_installation_query!("i.restore_pending"))
        .fetch_optional(executor)
        .await
        .map_err(|error| {
            match error
                .as_database_error()
                .and_then(|error| error.code())
                .as_deref()
            {
                Some("3F000" | "42P01" | "42703") => InstallationError::Incompatible,
                _ => InstallationError::Unavailable,
            }
        })?
        .ok_or(InstallationError::Incompatible)
}

pub use control::ControlLease;

/// No row means the installation is unavailable; NULL means the key was denied.
pub(crate) async fn inference_workspace(
    pool: &PgPool,
    origin: &str,
    id: Uuid,
    proof: &[u8],
) -> Result<Option<Uuid>, sqlx::Error> {
    installation_scalar(
        origin,
        current_installation_query!(closed "relay_hosted.qualified_key_workspace($1,$4,$5)"),
    )
    .bind(id)
    .bind(proof)
    .fetch_one(pool)
    .await
}
