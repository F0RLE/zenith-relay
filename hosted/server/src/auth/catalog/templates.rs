use super::*;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Layer {
    Global,
    Publisher,
    Model,
    Variant,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PartialPrices {
    #[serde(skip_serializing_if = "Option::is_none")]
    input: Option<Rate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached: Option<Rate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<Rate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    layer: Layer,
    target: String,
    expected_revision: String,
    rates: PartialPrices,
}

pub(in crate::auth) async fn read(
    State(s): State<App>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> http::ResponseResult {
    read_rule_settings(
        &s,
        id,
        &headers,
        db::current_installation_query!(closed "relay_hosted.owner_text_tariff_templates($1,$4,$5)"),
    )
    .await
}

pub(in crate::auth) async fn change(
    State(s): State<App>,
    Path(id): Path<Uuid>,
    req: Request,
) -> http::ResponseResult {
    let (tag, (revision, change)) =
        confirmation::prepare_closed_change(&s, req, |req| async move {
            let change = crate::setup::credential::<Change>(req)
                .await
                .ok_or_else(invalid)?;
            let revision = parse_revision(&change.expected_revision).ok_or_else(invalid)?;
            let rates = &change.rates;
            if change.target.len() > 160
                || [rates.input, rates.cached, rates.output]
                    .into_iter()
                    .flatten()
                    .any(|r| !r.fits_text_catalog())
            {
                return Err(invalid());
            }
            Ok((revision, change))
        })
        .await?;
    let layer = json!(change.layer);
    let result = sqlx::query_scalar::<_, String>(
        "SELECT relay_hosted.change_text_tariff_template($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .bind(id)
    .bind(layer.as_str().expect("tariff layer"))
    .bind(change.target)
    .bind(revision)
    .bind(json!(change.rates))
    .fetch_one(&s.pool)
    .await;
    Ok(match result.as_deref() {
        Ok("applied") => http::success(json!({"applied":true})),
        Ok("denied") => denied(),
        Ok("missing") => http::not_found().await,
        Ok("invalid") => invalid(),
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "tariff_template_changed",
            "Reload the current tariff template.",
        ),
        _ => unavailable(),
    })
}
