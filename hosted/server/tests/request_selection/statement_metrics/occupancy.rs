//! An idle quote cannot authorize a send once either kind of probe starts.
use super::*;

pub(super) async fn check(f: &Fixture, hold: &Held, source: Uuid, item: Uuid) {
    let idle = hold.projection(&f.worker).await;
    let mut busy = idle.clone();
    let rows = busy["items"].as_array_mut().unwrap();
    assert_eq!(rows.len(), 1000);
    let item_id = item.to_string();
    let selected = rows.iter_mut().find(|v| v["item"] == item_id).unwrap();
    assert_eq!(selected["busy"], false);
    selected["busy"] = json!(true);

    // Nothing in the fixture, including an otherwise successful claim, commits.
    for scheduled in [false, true] {
        let mut tx = f.admin.begin().await.unwrap();
        let lease = Uuid::new_v4();
        if scheduled {
            sqlx::query(
                "WITH job AS (
                    INSERT INTO relay_hosted.source_probe_jobs
                        (item,installation_id,settings_revision,rate_revision,due_at,lease)
                    SELECT $1,installation_id,1,1,clock_timestamp()+interval '1 minute',$2
                    FROM relay_hosted.local_account_supply WHERE item=$1
                    RETURNING *)
                 INSERT INTO relay_hosted.source_probe_attempts
                     (id,installation_id,source_id,item,rate_revision,claimed_at,month_utc,
                      bound_micro_usd,input_bound,output_bound)
                 SELECT lease,installation_id,$3,item,rate_revision,clock_timestamp(),
                     date_trunc('month',now() AT TIME ZONE 'UTC')::date,0,1,1 FROM job",
            )
            .bind(item)
            .bind(lease)
            .bind(source)
            .execute(&mut *tx)
            .await
            .unwrap();
        } else {
            sqlx::query(
                "INSERT INTO relay_hosted.text_check_attempts
                    (id,scope_id,source_id,digest,expires_at,claimed)
                 VALUES ($1,$2,$3,decode(repeat('00',32),'hex'),clock_timestamp()+interval '1 minute',true)",
            )
            .bind(lease)
            .bind(f.scope)
            .bind(source)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        sqlx::query("SET LOCAL ROLE route_worker")
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            hold.claim_on(&mut *tx, f.space, source, item, 1).await,
            "busy"
        );
        assert!(
            hold.projection(&mut *tx).await == busy,
            "live probe must block exactly its source (scheduled={scheduled})"
        );
        sqlx::query("RESET ROLE").execute(&mut *tx).await.unwrap();
        // An unfinished attempt with a replaced lease is not a live probe.
        let expire = if scheduled {
            "UPDATE relay_hosted.source_probe_jobs SET lease=gen_random_uuid() WHERE lease=$1"
        } else {
            "UPDATE relay_hosted.text_check_attempts SET expires_at=clock_timestamp() WHERE id=$1"
        };
        let changed = sqlx::query(expire)
            .bind(lease)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), 1);
        sqlx::query("SET LOCAL ROLE route_worker")
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(
            hold.projection(&mut *tx).await == idle,
            "stale probe must not change the quote (scheduled={scheduled})"
        );
        assert_eq!(
            hold.claim_on(&mut *tx, f.space, source, item, 1).await,
            "claimed"
        );
        tx.rollback().await.unwrap();
    }
}
