use super::{
    Error, ProvisionResult, Result, Vault, lock_transaction,
    provision::{ProxyInput, normalize_proxy_secret},
};
use sqlx::{Postgres, Transaction};
use zenith_relay_hosted_device::{CopyPlan, CopyProof, CopyState};

type Grant = (String, Option<sqlx::types::Json<CopyPlan>>, Option<Vec<u8>>);

fn state_of(row: &Grant) -> Result<CopyState> {
    match row.0.as_str() {
        "awaiting_approval" => Ok(CopyState::AwaitingApproval),
        "approved" => Ok(CopyState::Approved),
        "expired" => Ok(CopyState::Expired),
        "committed" => Ok(CopyState::Committed),
        _ => Err(Error::Database),
    }
}

async fn grant(
    tx: &mut Transaction<'_, Postgres>,
    origin: &str,
    proof: &CopyProof,
    applying: bool,
) -> Result<Option<Grant>> {
    if !Vault::legacy_allowed(tx, origin).await? {
        return Ok(None);
    }
    sqlx::query_as("SELECT * FROM relay_hosted.source_copy_access($1,$2,$3,$4,$5,$6)")
        .bind(origin)
        .bind(proof.installation_id)
        .bind(proof.device_id)
        .bind(proof.operation_id)
        .bind(proof.verifier().as_slice())
        .bind(applying)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| Error::Database)
}

impl Vault {
    pub(crate) async fn check_copy_worker(
        &self,
        origin: &str,
    ) -> std::result::Result<(), &'static str> {
        if !origin.starts_with("https://") {
            return Err("source copies require an HTTPS public origin");
        }
        crate::db::closed_setup(&self.pool, origin).await?;
        let ok: bool = sqlx::query_scalar("SELECT
            has_function_privilege('relay_hosted.desktop_legacy_allowed(text)','EXECUTE')
            AND has_function_privilege('relay_hosted.desktop_upload_allowed(text,uuid,boolean)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.desktop_authorized(text,bytea,uuid)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.bind_desktop_upload(text,bytea,uuid,uuid,boolean,bytea,bytea)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.mark_desktop_sign_in(text,bytea,uuid)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.change_desktop_trust(text,bytea,uuid,text,uuid,bytea,bytea,bigint,bigint,boolean,boolean,bigint)','EXECUTE')
            AND has_function_privilege('relay_hosted.source_copy_access(text,uuid,uuid,uuid,bytea,boolean)','EXECUTE')
            AND has_function_privilege('relay_hosted.finish_source_copy(text,uuid,uuid,uuid,bytea)','EXECUTE')
            AND has_table_privilege('relay_hosted.desktop_copy_proxies','SELECT')
            AND has_table_privilege('relay_hosted.desktop_copy_proxies','INSERT')
            AND has_function_privilege('relay_hosted.web_source_access(text,uuid,uuid,bytea)','EXECUTE')
            AND has_function_privilege('relay_hosted.web_source_upload_plan(text,uuid,uuid,bytea)','EXECUTE')
            AND has_function_privilege('relay_hosted.web_key_upload_plan(text,uuid,uuid,bytea)','EXECUTE')
            AND has_function_privilege('relay_hosted.openrouter_web_authorization(text,uuid,uuid,bytea,text)','EXECUTE')
            AND has_function_privilege('relay_hosted.web_grant_target(text,uuid,uuid,bytea)','EXECUTE')
            AND has_function_privilege('relay_hosted.web_copilot_rebind_target(text,uuid,uuid,bytea)','EXECUTE')
            AND has_function_privilege('relay_hosted.web_subscription_target(text,uuid,uuid,bytea)','EXECUTE')
            AND has_function_privilege('relay_hosted.finish_partner_verification(text,uuid,uuid,bytea)','EXECUTE')
            AND has_function_privilege('relay_hosted.prepare_web_source_edit(text,uuid,uuid,bytea,boolean)','EXECUTE')
            AND has_function_privilege('relay_hosted.finish_web_source(text,uuid,uuid,bytea)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.approve_web_source(text,bytea,uuid,text,text,text[],boolean,bytea,bytea)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.approve_subscription_key(text,bytea,uuid,text,text,text[],bytea,bytea,text,uuid,bigint)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.approve_web_source_edit(text,bytea,uuid,text,text,bytea,bytea,uuid,bigint,text)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.owner_source_configuration(text,bytea,uuid)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.web_source_receipt(text,bytea,uuid)','EXECUTE')
            AND NOT has_any_column_privilege('relay_hosted.web_source_intakes','SELECT,INSERT,UPDATE')
            AND NOT has_table_privilege('relay_hosted.web_source_intakes','DELETE,TRUNCATE')
            AND has_function_privilege('relay_hosted.take_owner_proxy_import(text,uuid,uuid,bytea)','EXECUTE')
            AND has_table_privilege('relay_hosted.owner_saved_proxies','SELECT')
            AND has_table_privilege('relay_hosted.owner_saved_proxies','INSERT')
            AND has_table_privilege('relay_hosted.owner_proxy_sources','INSERT')
            AND NOT has_function_privilege('relay_hosted.approve_owner_proxy_import(text,bytea,uuid,bytea,bytea)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.change_owner_proxies(text,bytea,uuid[],text)','EXECUTE')
            AND NOT has_any_column_privilege('relay_hosted.owner_proxy_imports','SELECT,INSERT,UPDATE')
            AND NOT has_table_privilege('relay_hosted.owner_proxy_imports','DELETE,TRUNCATE')
            AND NOT has_any_column_privilege('relay_hosted.owner_saved_proxies','UPDATE')
            AND NOT has_table_privilege('relay_hosted.owner_saved_proxies','DELETE,TRUNCATE')
            AND NOT has_any_column_privilege('relay_hosted.owner_proxy_sources','UPDATE')
            AND NOT has_table_privilege('relay_hosted.owner_proxy_sources','DELETE,TRUNCATE')
            AND NOT has_function_privilege('relay_hosted.review_source_copy(text,bytea,uuid,uuid,uuid,uuid,jsonb,bytea,bytea,bigint,bytea,bigint,bigint,boolean,boolean,bigint)','EXECUTE')
            AND NOT has_function_privilege('relay_hosted.cancel_source_copy(text,bytea,uuid,uuid,uuid,uuid,jsonb,bytea,bytea,bigint)','EXECUTE')
            AND NOT has_any_column_privilege('relay_hosted.desktop_source_copies','SELECT,INSERT,UPDATE')
            AND NOT has_table_privilege('relay_hosted.desktop_source_copies','DELETE,TRUNCATE')")
            .fetch_one(&self.pool).await.map_err(|_| "cannot verify source copy role")?;
        if ok {
            Ok(())
        } else {
            Err("source copies require scoped vault grants")
        }
    }

    pub(crate) async fn copy_status(
        &self,
        origin: &str,
        proof: &CopyProof,
    ) -> Result<Option<(CopyState, bool)>> {
        if proof.installation_id != self.installation {
            return Ok(None);
        }
        crate::db::closed_setup(&self.pool, origin)
            .await
            .map_err(|_| Error::Database)?;
        let mut tx = self.pool.begin().await.map_err(|_| Error::Database)?;
        let Some(row) = grant(&mut tx, origin, proof, false).await? else {
            return Ok(None);
        };
        let state = state_of(&row)?;
        let reuse_proxy = if let (CopyState::Approved, Some(plan)) = (state, row.1)
            && let Some(binding) = plan.proxy.as_ref().and_then(|p| p.binding_id)
        {
            self.has_active_proxy_copy(&mut tx, proof.device_id, binding)
                .await?
        } else {
            false
        };
        Ok(Some((state, reuse_proxy)))
    }

    pub(crate) async fn commit_source_copy(
        &self,
        origin: &str,
        proof: &CopyProof,
        provider: &str,
        proxy: Option<&str>,
    ) -> Result<Option<CopyState>> {
        if proof.installation_id != self.installation {
            return Ok(None);
        }
        let proxy = proxy
            .map(|raw| {
                let normalized = normalize_proxy_secret(raw)?;
                (normalized.as_str() == raw)
                    .then_some(normalized)
                    .ok_or(Error::Invalid)
            })
            .transpose()?;
        let proxy = proxy.as_ref().map(|p| p.as_str());
        let mut tx = self.pool.begin().await.map_err(|_| Error::Database)?;
        let Some(row) = grant(&mut tx, origin, proof, true).await? else {
            return Ok(None);
        };
        let state = state_of(&row)?;
        if state != CopyState::Approved {
            return Ok(Some(state));
        }
        let (_, Some(plan), Some(tag)) = row else {
            return Err(Error::Database);
        };
        if !plan.valid() || plan.origin != origin {
            return Err(Error::Conflict);
        }
        let binding = plan.proxy.as_ref().and_then(|p| p.binding_id);
        let reuse = proxy.is_none() && binding.is_some();
        if !reuse && !proof.matches_payload(&plan, &tag, provider, proxy) {
            return Err(Error::Conflict);
        }
        // Like qualification, take the authority fence before the vault lock.
        lock_transaction(&mut tx, true).await?;
        let current = grant(&mut tx, origin, proof, false)
            .await?
            .as_ref()
            .map(state_of)
            .transpose()?;
        if current != Some(CopyState::Approved) {
            return Ok(current);
        }
        self.verify_marker()?;
        let proxy = match (binding, proxy) {
            (Some(binding), None) => {
                let saved = self
                    .reuse_proxy_copy(&mut tx, proof.device_id, binding)
                    .await?;
                let url = std::str::from_utf8(saved.url()).map_err(|_| Error::Storage)?;
                if !proof.matches_payload(&plan, &tag, provider, Some(url)) {
                    return Err(Error::Conflict);
                }
                Some(ProxyInput::Reused(saved))
            }
            (Some(binding), Some(url)) => Some(ProxyInput::SharedUpload {
                device: proof.device_id,
                binding,
                url: url.as_bytes(),
            }),
            (None, proxy) => proxy.map(|url| ProxyInput::Private(url.as_bytes())),
        };
        let result = self
            .stage_api(
                &mut tx,
                proof.operation_id,
                plan.source_id,
                provider.as_bytes(),
                proxy,
            )
            .await?;
        if result != ProvisionResult::Created {
            return Err(Error::Conflict);
        }
        let finished: bool =
            sqlx::query_scalar("SELECT relay_hosted.finish_source_copy($1,$2,$3,$4,$5)")
                .bind(origin)
                .bind(proof.installation_id)
                .bind(proof.device_id)
                .bind(proof.operation_id)
                .bind(proof.verifier().as_slice())
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| Error::Database)?;
        if !finished {
            return Ok(Some(CopyState::Expired));
        }
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(Some(CopyState::Committed))
    }
}
