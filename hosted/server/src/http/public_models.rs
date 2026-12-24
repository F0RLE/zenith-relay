use super::{Arc, Response, State, StateData, StatusCode, error, success};
use crate::{
    accounting::Rate,
    auth::{RetailReferences, TextPriceTerms},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize, Serialize)]
struct Pair<T> {
    input: T,
    output: T,
}

#[derive(Deserialize, Serialize)]
struct Published {
    model: String,
    publisher: Option<String>,
    revision: String,
    effective_at_s: i64,
    protocol: String,
    terms: TextPriceTerms,
    rates: Pair<Rate>,
    #[serde(default, skip_serializing_if = "is_false")]
    base_only: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    bands: Vec<SaleBand>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Serialize)]
struct Comparison<'a> {
    input: Rate,
    output: Rate,
    source: Option<&'a str>,
    discount_tenths: Pair<Option<u16>>,
}

#[derive(Deserialize, Serialize)]
struct SaleBand {
    after: u64,
    rates: Pair<Option<Rate>>,
}

#[derive(Serialize)]
struct BandComparison<'a> {
    after: u64,
    reference: Comparison<'a>,
}

#[derive(Default, Serialize)]
struct Comparisons<'a> {
    official: Option<Comparison<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_reference: Option<Comparison<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    band_references: Vec<BandComparison<'a>>,
}

#[derive(Serialize)]
struct Entry<'a> {
    #[serde(flatten)]
    published: Published,
    #[serde(flatten)]
    comparisons: Comparisons<'a>,
}

#[derive(Serialize)]
struct Catalog<'a> {
    items: Vec<Entry<'a>>,
    has_more: bool,
}

fn snapshot(state: &StateData) -> Option<RetailReferences<'_>> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    Some(RetailReferences::snapshot(state, true, now.as_secs()))
}

fn compare<'a>(
    references: &RetailReferences<'a>,
    model: &str,
    rates: &Pair<Rate>,
    base_only: bool,
    bands: &[SaleBand],
) -> Comparisons<'a> {
    let Some(price) = references.get(model) else {
        return Comparisons::default();
    };
    let pair = |sale: &Pair<Rate>, input, output| Comparison {
        input,
        output,
        source: price.source,
        discount_tenths: Pair {
            input: sale.input.saving_tenths(input),
            output: sale.output.saving_tenths(output),
        },
    };
    let comparison = pair(rates, price.input, price.output);
    // Existing clients understand `official` only for verified flat offers.
    if price.source.is_some() && !base_only {
        return Comparisons {
            official: Some(comparison),
            ..Comparisons::default()
        };
    }
    // Never stretch a base quote or a shorter reference interval over a paid band.
    let mut band_references = Vec::new();
    for (i, sale) in bands.iter().enumerate() {
        let Ok(index) = price.bands.binary_search_by_key(&sale.after, |b| b.after) else {
            continue;
        };
        let reference = price.bands[index];
        if !reference.input.fits_text_catalog()
            || !reference.output.fits_text_catalog()
            || price
                .bands
                .get(index + 1)
                .is_some_and(|next| bands.get(i + 1).is_none_or(|end| next.after < end.after))
        {
            continue;
        }
        let active = Pair {
            input: sale.rates.input.unwrap_or(rates.input),
            output: sale.rates.output.unwrap_or(rates.output),
        };
        band_references.push(BandComparison {
            after: sale.after,
            reference: pair(&active, reference.input, reference.output),
        });
    }
    Comparisons {
        official: None,
        base_reference: Some(comparison),
        band_references,
    }
}

pub(crate) fn add_customer_comparisons(state: &StateData, rows: &mut [Value]) {
    let Some(references) = snapshot(state) else {
        return;
    };
    // Enrich only the workspace's authorized listings, never the anonymous list.
    for row in rows {
        add_comparison(&references, row);
    }
}

fn add_comparison(references: &RetailReferences<'_>, row: &mut Value) {
    let (Some(model), Ok(rates)) = (
        row["model"].as_str(),
        Pair::<Rate>::deserialize(&row["rates"]),
    ) else {
        return;
    };
    let raw = &row["terms"]["bands"];
    let base_only = raw.as_array().is_some_and(|bands| !bands.is_empty());
    let bands = Vec::<SaleBand>::deserialize(raw).unwrap_or_default();
    let comparison = compare(references, model, &rates, base_only, &bands);
    if let Some(verified) = comparison.official {
        row["official"] = json!(verified);
    } else if let Some(base) = comparison.base_reference {
        row["base_reference"] = json!(base);
    }
    if !comparison.band_references.is_empty() {
        row["band_references"] = json!(comparison.band_references);
    }
}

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
    let Ok(Json(rows)) =
        sqlx::query_scalar::<_, Json<Vec<Published>>>("SELECT relay_hosted.public_text_models($1)")
            .bind(&state.origin)
            .fetch_one(&state.pool)
            .await
    else {
        return unavailable();
    };
    let references = snapshot(&state);
    let items = rows
        .into_iter()
        .map(|published| {
            let comparisons = references
                .as_ref()
                .map_or_else(Comparisons::default, |refs| {
                    compare(
                        refs,
                        &published.model,
                        &published.rates,
                        published.base_only,
                        &published.bands,
                    )
                });
            Entry {
                published,
                comparisons,
            }
        })
        .collect();
    success(Catalog {
        items,
        has_more: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PublicPricing;
    use zenith_relay_core::pricing::{DEFAULT_CATALOG_MAX_AGE_MS, PricingCatalog};

    #[test]
    fn customer_and_public_prices_share_verified_savings_and_only_compare_the_active_pair() {
        let official: PublicPricing = serde_json::from_value(json!({
            "official": { "fixture": {
                "input": "2", "output": "20", "cached": "1",
                "source": "https://prices.example.org/text", "expires_at_s": 100
            }}
        }))
        .unwrap();
        let refs = RetailReferences {
            official: &official,
            catalog: None,
            now: 99,
        };
        let listing = json!({
            "model": "fixture", "rates": {"input":"0.03", "output":"20", "cached":"0.01"},
            "scheduled_change": {"rates": {"input":"2", "output":"2", "cached":"1"}}
        });
        let mut row = listing.clone();
        add_comparison(&refs, &mut row);
        let expected = json!({
            "input":"2.000000000000", "output":"20.000000000000",
            "source":"https://prices.example.org/text", "discount_tenths":{"input":985,"output":null}
        });
        let rates = Pair::deserialize(&listing["rates"]).unwrap();
        assert_eq!(
            json!(compare(&refs, "fixture", &rates, false, &[])),
            json!({"official":expected})
        );
        assert_eq!(
            row.as_object_mut().unwrap().remove("official"),
            Some(expected.clone())
        );
        assert_eq!(row, listing);

        row["terms"] = json!({"bands":[{"after":128000,"rates":{"input":"3"}}]});
        add_comparison(&refs, &mut row);
        assert!(row.get("official").is_none());
        assert_eq!(row["base_reference"], expected);
        assert!(row.get("band_references").is_none());
        assert_eq!(
            json!(compare(&refs, "fixture", &rates, true, &[])),
            json!({"official":null, "base_reference":expected})
        );
    }

    #[test]
    fn catalog_base_savings_require_fresh_exact_rates_and_never_replace_expired_verification() {
        let official: PublicPricing = serde_json::from_value(json!({
            "official": { "expired": {
                "input":"1", "output":"2", "source":"https://prices.example.org/", "expires_at_s":2
            }}
        }))
        .unwrap();
        let quote = json!({
            "litellm_provider":"openai", "input_cost_per_token":8e-6, "output_cost_per_token":40e-6,
            "input_cost_per_token_above_128k_tokens":16e-6, "cache_creation_input_token_cost":10e-6
        });
        let catalog = PricingCatalog::from_litellm_payload(
            &json!({
                "fixture":quote, "expired":quote, "openai/gpt-alias":quote
            }),
            None,
            Some(1000),
            false,
        )
        .unwrap();
        let mut refs = RetailReferences {
            official: &official,
            catalog: Some(Arc::new(catalog)),
            now: 2,
        };
        let mut row = json!({
            "model":"fixture", "rates":{"input":"0.2","output":"1","cached":"0.01"},
            "terms":{"short":"0.25","long":"0.5","bands":[{"after":128000,"rates":{"input":"0.4"}}]}
        });
        let expected = json!({
            "input":"8.000000000000","output":"40.000000000000","source":null,
            "discount_tenths":{"input":975,"output":975}
        });
        let rates = Pair::deserialize(&row["rates"]).unwrap();
        add_comparison(&refs, &mut row);
        assert_eq!(row["base_reference"], expected);
        assert_eq!(
            row["band_references"],
            json!([{"after":128000,"reference":{
                "input":"16.000000000000","output":"40.000000000000","source":null,
                "discount_tenths":{"input":975,"output":975}
            }}])
        );
        assert!(row.get("official").is_none());
        for tiered in [false, true] {
            assert_eq!(
                json!(compare(&refs, "fixture", &rates, tiered, &[])),
                json!({"official":null,"base_reference":expected})
            );
        }
        for model in ["missing", "gpt-alias", "expired"] {
            assert_eq!(
                json!(compare(&refs, model, &rates, false, &[])),
                json!({"official":null})
            );
        }
        refs.now = 1 + DEFAULT_CATALOG_MAX_AGE_MS / 1000;
        let mut old = json!({"model":"fixture","rates":{"input":"0.2","output":"1"}});
        let before = old.clone();
        add_comparison(&refs, &mut old);
        assert_eq!(old, before);
    }

    #[test]
    fn customer_context_comparisons_use_matching_standard_prices_and_the_active_sale() {
        let official: PublicPricing = serde_json::from_value(json!({
            "official": { "verified": {
                "input":"8","output":"40","source":"https://prices.example.org/","expires_at_s":3,
                "bands":[{"after":272000,"input":"10","output":"50"}]
            }}
        }))
        .unwrap();
        let quote = json!({
            "litellm_provider":"openai","input_cost_per_token":8e-6,"output_cost_per_token":40e-6,
            "input_cost_per_token_above_272k_tokens":16e-6,"output_cost_per_token_above_272k_tokens":60e-6,
            "input_cost_per_token_above_200k_tokens_priority":25e-6
        });
        let catalog = PricingCatalog::from_litellm_payload(
            &json!({
                "fixture":quote, "verified":quote, "openai/gpt-other":quote
            }),
            None,
            Some(1000),
            false,
        )
        .unwrap();
        let mut refs = RetailReferences {
            official: &official,
            catalog: Some(Arc::new(catalog)),
            now: 2,
        };
        let listing = |model: &str| {
            json!({
                "model":model,"rates":{"input":"0.2","output":"1"},
                "terms":{"bands":[
                    {"after":200000,"rates":{"input":"0.3"}},
                    {"after":272000,"rates":{"input":"0.4","output":"3"}}
                ]},
                "scheduled_change":{"terms":{"bands":[{"after":272000,"rates":{"input":"5"}}]}}
            })
        };
        let mut row = listing("fixture");
        add_comparison(&refs, &mut row);
        assert_eq!(
            row["band_references"],
            json!([{"after":272000,"reference":{
                "input":"16.000000000000","output":"60.000000000000","source":null,
                "discount_tenths":{"input":975,"output":950}
            }}])
        );
        let mut verified = listing("verified");
        add_comparison(&refs, &mut verified);
        assert_eq!(
            verified["band_references"],
            json!([{"after":272000,"reference":{
                "input":"10.000000000000","output":"50.000000000000","source":"https://prices.example.org/",
                "discount_tenths":{"input":960,"output":940}
            }}])
        );
        for (model, now) in [
            ("gpt-other", 2),
            ("verified", 3),
            ("fixture", 1 + DEFAULT_CATALOG_MAX_AGE_MS / 1000),
        ] {
            refs.now = now;
            let mut hidden = listing(model);
            add_comparison(&refs, &mut hidden);
            assert_eq!(hidden, listing(model));
        }
    }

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
