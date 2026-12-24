use super::*;

const ADDRESS: &str = "TDp4x8kCJ6aHz8wnqZgkaVQAm2ajH1og3L";
const ROUTES: &str = "
[[referral_payouts]]
preset = 'usdt-tron'
fee_micro_usd = 3000000
fee_payer = 'recipient'
";

async fn referrals(site: &Site, session: &str) -> Value {
    site.get("account/referrals")
        .header(header::COOKIE, session)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["data"]
        .clone()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn referral_payout_and_api_transfer_apply_exactly_once() {
    let config = crate::config::Config::parse(&format!(
        "{}\n{ROUTES}",
        include_str!("../../../config.example.toml")
    ))
    .unwrap();
    with_configured_site(
        |customer| customer.referral_payouts = config.referral_payouts,
        async |site, boot, _, _, _| {
            db::enable_runtime_workspace(boot, &site.url).await.unwrap();
            let session = cookie(&site.sign_in("google", "first").await, SESSION);
            let account = site.account(&session).await;
            let csrf = account["csrf_token"].as_str().unwrap();
            let initial = referrals(site, &session).await;
            let invite = format!("?ref={}", initial["code"].as_str().unwrap());
            let attempt = site.start_with_query("telegram", None, &invite).await;
            let invited = cookie(&site.callback("telegram", &attempt, "invited").await, SESSION);
            let invited_space = Uuid::parse_str(
                site.account(&invited).await["workspace_id"].as_str().unwrap()
            ).unwrap();
            sqlx::query(
                "WITH merchant AS (INSERT INTO relay_hosted.merchant_bindings(provider_id,environment,merchant_identity)
                    VALUES('fixture','live','payout-fixture') RETURNING id)
                 INSERT INTO relay_hosted.payment_intents(workspace_id,operation_id,quote_id,merchant_binding_id,
                    merchant_reference,quoted_currency,quoted_amount_minor,credit_micro_usd)
                 SELECT $1,gen_random_uuid(),gen_random_uuid(),id,'mature-funds','USD',120000,1200000000 FROM merchant",
            )
            .bind(invited_space)
            .execute(boot)
            .await
            .unwrap();
            let _receipt: Uuid = sqlx::query_scalar(
                "SELECT relay_hosted.post_verified_payment(id,'mature-funds','mature-funds','USD',120000)
                 FROM relay_hosted.merchant_bindings WHERE merchant_identity='payout-fixture'",
            ).fetch_one(boot).await.unwrap();
            sqlx::raw_sql(
                "ALTER TABLE relay_hosted.referral_payments DISABLE TRIGGER immutable_referral_payment;
                 UPDATE relay_hosted.referral_payments SET releases_at=now()-interval '1 hour';
                 ALTER TABLE relay_hosted.referral_payments ENABLE TRIGGER immutable_referral_payment;",
            ).execute(boot).await.unwrap();

            let quote = referrals(site, &session).await;
            assert_eq!(quote["available_micro_usd"], "60000000");
            let terms = &quote["payout_methods"][0];
            assert_eq!(terms["code"], "usdt-tron");
            assert_eq!(terms["fee_micro_usd"], "3000000");
            let command = json!({
                "operation_id": Uuid::new_v4(), "method": terms["code"], "terms_revision": terms["revision"],
                "due_at_s": quote["next_payout_at_s"], "amount_micro_usd": "50000000", "address": ADDRESS,
            });
            let submit = |body: &Value, token: &str| site.post("account/referrals/redeem")
                .header(header::COOKIE, &session).header("x-relay-csrf", token).json(body).send();
            let denied = submit(&command, &"0".repeat(64)).await.unwrap();
            assert_eq!(denied.status(), StatusCode::FORBIDDEN);
            for (field, value, status, error) in [
                ("address", json!("TDp4x8kCJ6aHz8wnqZgkaVQAm2ajH1og3M"), StatusCode::BAD_REQUEST, "referral_address"),
                ("terms_revision", json!("e".repeat(64)), StatusCode::CONFLICT, "referral_changed"),
            ] {
                let mut invalid = command.clone();
                invalid[field] = value;
                let reply = submit(&invalid, csrf).await.unwrap();
                assert_eq!(reply.status(), status);
                assert_eq!(reply.json::<Value>().await.unwrap()["error"]["code"], error);
            }
            for _ in 0..2 {
                let reply = submit(&command, csrf).await.unwrap().error_for_status().unwrap();
                assert_eq!(reply.json::<Value>().await.unwrap()["data"]["applied"], true);
            }
            let saved = referrals(site, &session).await;
            assert_eq!(saved["reserved_micro_usd"], "50000000");
            assert_eq!(saved["available_micro_usd"], "10000000");
            assert_eq!(saved["payouts"].as_array().unwrap().len(), 1);
            assert_eq!(saved["payouts"][0]["wallet"]["asset_amount_atomic"], "47000000");
            assert_eq!(saved["payouts"][0]["wallet"]["address"], ADDRESS);
            assert_eq!(referrals(site, &invited).await["payouts"], json!([]));

            let transfer = json!({
                "operation_id": Uuid::new_v4(), "method": "api", "amount_micro_usd": "10000000",
                "fee_micro_usd": "0", "due_at_s": 0,
            });
            // The customer may lose the response after the server has applied the transfer.
            drop(submit(&transfer, csrf).await.unwrap().error_for_status().unwrap());
            assert_eq!(referrals(site, &session).await["available_micro_usd"], "0");
            let retry = submit(&transfer, csrf).await.unwrap().error_for_status().unwrap();
            assert_eq!(retry.json::<Value>().await.unwrap()["data"]["applied"], true);
            assert_eq!(site.account(&session).await["wallet"]["available_micro_usd"], "10000000");

            let mut different_amount = transfer.clone();
            different_amount["amount_micro_usd"] = json!("1");
            let conflict = submit(&different_amount, csrf).await.unwrap();
            assert_eq!(conflict.status(), StatusCode::CONFLICT);
            assert_eq!(conflict.json::<Value>().await.unwrap()["error"]["code"], "referral_changed");
            assert_eq!(site.account(&session).await["wallet"]["available_micro_usd"], "10000000");
        },
    )
    .await;
}
