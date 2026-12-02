use super::{Arc, Response, State, StateData, StatusCode, error, success};
use crate::accounting::Rate;
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize, Serialize)]
struct Rates {
    input: Rate,
    output: Rate,
}

#[derive(Deserialize, Serialize)]
struct Published {
    model: String,
    revision: String,
    effective_at_s: i64,
    rates: Rates,
}

#[derive(Serialize)]
struct Pair<T> {
    input: T,
    output: T,
}

#[derive(Serialize)]
struct Comparison<'a> {
    input: Rate,
    output: Rate,
    source: &'a str,
    discount_tenths: Pair<Option<u16>>,
}

#[derive(Serialize)]
struct Entry<'a> {
    #[serde(flatten)]
    published: Published,
    official: Option<Comparison<'a>>,
}

#[derive(Serialize)]
struct Catalog<'a> {
    items: Vec<Entry<'a>>,
    has_more: bool,
}

const LANDING_LIMIT: usize = 4;

pub(super) async fn read(State(state): State<Arc<StateData>>) -> Response {
    let unavailable = || {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "Service unavailable.",
        )
    };
    if crate::db::closed_setup(&state.pool, &state.origin)
        .await
        .is_err()
    {
        return unavailable();
    }
    if !state.public_pricing.enabled {
        return success(Catalog {
            items: Vec::new(),
            has_more: false,
        });
    }
    let Ok(Json(rows)) = sqlx::query_scalar::<_, Json<Vec<Published>>>(
        "SELECT relay_hosted.public_text_models($1, true)",
    )
    .bind(&state.origin)
    .fetch_one(&state.pool)
    .await
    else {
        return unavailable();
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok();
    let has_more = rows.len() > LANDING_LIMIT;
    let items = rows
        .into_iter()
        .take(LANDING_LIMIT)
        .map(|published| {
            let official = now
                .and_then(|t| {
                    state
                        .public_pricing
                        .reference(&published.model, t.as_secs())
                })
                .map(|p| Comparison {
                    input: p.input,
                    output: p.output,
                    source: &p.source,
                    discount_tenths: Pair {
                        input: published.rates.input.saving_tenths(p.input),
                        output: published.rates.output.saving_tenths(p.output),
                    },
                });
            Entry {
                published,
                official,
            }
        })
        .collect();
    success(Catalog { items, has_more })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn savings_are_exact_and_never_round_up() {
        let saving = |retail: &str, official: &str| {
            retail
                .parse::<Rate>()
                .unwrap()
                .saving_tenths(official.parse().unwrap())
        };
        assert_eq!(saving("0.03", "2"), Some(985));
        assert_eq!(saving("0.625", "20"), Some(968));
        assert_eq!(saving("0.000000000001", "999999999999"), Some(999));
        assert_eq!(saving("0", "5"), Some(1000));
        for (retail, official) in [("0", "0"), ("1", "0"), ("1", "1"), ("0.9999", "1")] {
            assert_eq!(saving(retail, official), None);
        }
    }
}
