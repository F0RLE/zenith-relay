//! Project discovery never follows a URL supplied by the issuer. Onboarding
//! is a single opt-in mutation; subsequent polls and confirmation are reads.
use super::super::{INELIGIBLE, PROJECT_REQUIRED, UNAVAILABLE, client, profile::Profile};
use super::*;
use std::time::Duration;

fn metadata(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        (1..=64).contains(&s.len())
            && s.as_bytes()[0].is_ascii_alphanumeric()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

fn project(value: &Value) -> Result<Option<String>> {
    let mut id = None;
    for name in [
        "cloudaicompanionProject",
        "cloudaicompanion_project",
        "projectId",
        "project",
    ] {
        let Some(field) = value.get(name).filter(|v| !v.is_null()) else {
            continue;
        };
        let raw = field
            .as_str()
            .or_else(|| field["id"].as_str())
            .ok_or(INVALID)?;
        let raw = raw.strip_prefix("projects/").unwrap_or(raw);
        if !(6..=30).contains(&raw.len())
            || project_id(raw).is_none()
            || matches!(
                raw,
                "default-cli-project" | "outside-of-project" | "agy-sobi-project"
            )
            || id.is_some_and(|prior| prior != raw)
        {
            return Err(INVALID);
        }
        id = Some(raw);
    }
    Ok(id.map(str::to_owned))
}

fn observe<'a>(data: &'a Value, facts: &mut Profile) -> Result<Option<&'a str>> {
    let tier = |names: [&str; 2]| names.into_iter().find_map(|k| metadata(&data[k]["id"]));
    let paid = tier(["paidTier", "paid_tier"]);
    let current = tier(["currentTier", "current_tier"]);
    let selected = paid.or(current).or_else(|| {
        ["allowedTiers", "allowed_tiers"]
            .into_iter()
            .filter_map(|key| data[key].as_array())
            .flatten()
            .find(|t| t["isDefault"] == true || t["is_default"] == true)
            .and_then(|t| metadata(&t["id"]))
    });
    if !data["projectValidationError"].is_null()
        || !data["project_validation_error"].is_null()
        || data.get("eligible").is_some_and(|v| v != true)
    {
        return Err(INELIGIBLE);
    }
    for name in ["ineligibleTiers", "ineligible_tiers"] {
        if let Some(list) = data.get(name) {
            for denied in list.as_array().ok_or(INELIGIBLE)? {
                let field = |a: &str, b: &str| match (denied.get(a), denied.get(b)) {
                    (Some(x), Some(y)) if x != y => None,
                    (Some(x), _) | (_, Some(x)) => metadata(x),
                    _ => None,
                };
                let id = field("tierId", "tier_id").ok_or(INELIGIBLE)?;
                if selected.is_none_or(|s| id.eq_ignore_ascii_case(s))
                    || !matches!(
                        field("reasonCode", "reason_code"),
                        Some(
                            "DASHER_USER"
                                | "INELIGIBLE_ACCOUNT"
                                | "NON_USER_ACCOUNT"
                                | "RESTRICTED_AGE"
                                | "RESTRICTED_NETWORK"
                                | "UNKNOWN_LOCATION"
                                | "UNSUPPORTED_CLIENT"
                                | "UNSUPPORTED_LOCATION"
                                | "VALIDATION_REQUIRED"
                        )
                    )
                {
                    return Err(INELIGIBLE);
                }
            }
        }
    }
    if let Some(id) = paid {
        facts.paid_tier = Some(id.into());
    }
    if let Some(id) = current {
        facts.current_tier = Some(id.into());
    }
    if let Some(region) = ["region", "regionCode", "region_code"]
        .into_iter()
        .find_map(|k| metadata(&data[k]))
    {
        facts.region = Some(region.into());
    }
    facts.rate_limit_tier = facts
        .paid_tier
        .clone()
        .or_else(|| facts.current_tier.clone());
    Ok(selected)
}

async fn request(
    http: &Client,
    token: &str,
    device_key: &str,
    req: RequestBuilder,
) -> Result<Value> {
    let req = req
        .headers(client::antigravity_headers(device_key))
        .bearer_auth(token);
    strict(&exchange::send(http, req).await?)
}

async fn load(http: &Client, token: &str, device_key: &str, id: Option<&str>) -> Result<Value> {
    let mut body = json!({"metadata":{"ideType":"ANTIGRAVITY"},"mode":"FULL_ELIGIBILITY_CHECK"});
    if let Some(id) = id {
        body["cloudaicompanionProject"] = id.into();
    }
    request(
        http,
        token,
        device_key,
        http.post(format!("{GOOGLE_ROOT}:loadCodeAssist"))
            .json(&body),
    )
    .await
}

fn operation(data: &Value) -> Result<&str> {
    let raw = data["name"].as_str().ok_or(INVALID)?;
    let path = raw.strip_prefix('/').unwrap_or(raw);
    let path = path.strip_prefix("v1internal/").unwrap_or(path);
    if raw.len() > 512
        || path.starts_with("v1internal/")
        || path.split('/').any(|s| {
            matches!(s, "" | "." | "..")
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
        })
        || path.rsplit('/').nth(1) != Some("operations")
    {
        return Err(INVALID);
    }
    Ok(path)
}

async fn onboard(http: &Client, token: &str, device_key: &str, tier: &str) -> Result<String> {
    let req = http
        .post(format!("{GOOGLE_ROOT}:onboardUser"))
        .json(&json!({"tierId":tier,"metadata":{"ideType":"ANTIGRAVITY"}}));
    let mut data = request(http, token, device_key, req).await?;
    let mut path = None;
    for attempt in 0..=12 {
        if data["done"] == true {
            if let Some(expected) = path.as_deref()
                && data.get("name").is_some()
                && operation(&data)? != expected
            {
                return Err(INVALID);
            }
            return project(&data["response"])?.ok_or(PROJECT_REQUIRED);
        }
        if !data["done"].is_null() && data["done"] != false {
            return Err(INVALID);
        }
        let name = operation(&data)?;
        if path.as_deref().is_some_and(|previous| previous != name) {
            return Err(INVALID);
        }
        path = Some(name.to_owned());
        if attempt == 12 {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        data = request(
            http,
            token,
            device_key,
            http.get(format!("{GOOGLE_ROOT}/{name}")),
        )
        .await?;
    }
    Err(UNAVAILABLE)
}

pub(in crate::providers::partner) async fn load_project(
    http: &Client,
    token: &str,
    device_key: &str,
    consent: bool,
    facts: &mut Profile,
) -> Result<String> {
    tokio::time::timeout(Duration::from_secs(45), async {
        let first = load(http, token, device_key, None).await?;
        let tier = observe(&first, facts)?;
        let (id, created) = match project(&first)? {
            Some(id) => (id, false),
            None if consent => (
                onboard(http, token, device_key, tier.ok_or(INELIGIBLE)?).await?,
                true,
            ),
            None => return Err(PROJECT_REQUIRED),
        };
        if created || facts.paid_tier.is_none() {
            let second = load(http, token, device_key, Some(&id)).await?;
            observe(&second, facts)?;
            match project(&second)? {
                Some(other) if other != id => return Err(INVALID),
                None if created => return Err(PROJECT_REQUIRED),
                _ => {}
            }
        }
        Ok(id)
    })
    .await
    .map_err(|_| UNAVAILABLE)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::auth_fixture;
    const HOST: &str = "cloudcode-pa.googleapis.com";
    const LOAD: &str = "POST /v1internal:loadCodeAssist";

    #[tokio::test]
    async fn project_creation_requires_consent_and_verifies_the_polled_result() {
        let available = json!({"allowedTiers":[{"isDefault":true,"id":"free"}],"region":"us"});
        let (http, peer) = auth_fixture::peer(vec![(HOST, LOAD, 200, available.clone())]).await;
        assert_eq!(
            load_project(&http, "fixture", "source", false, &mut Profile::default()).await,
            Err(PROJECT_REQUIRED)
        );
        assert_eq!(peer.await.unwrap().len(), 1);
        let (http, peer) = auth_fixture::peer(vec![
            (HOST, LOAD, 200, available),
            (
                HOST,
                "POST /v1internal:onboardUser",
                200,
                json!({"name":"operations/1"}),
            ),
            (
                HOST,
                "GET /v1internal/operations/1",
                200,
                json!({"done":true,
                    "response":{"cloudaicompanionProject":{"id":"projects/test-123"}}}),
            ),
            (
                HOST,
                LOAD,
                200,
                json!({"projectId":"test-123","paidTier":{"id":"pro"},
                    "currentTier":{"id":"free"}}),
            ),
        ])
        .await;
        let mut facts = Profile::default();
        assert_eq!(
            load_project(&http, "fixture", "source", true, &mut facts)
                .await
                .unwrap(),
            "test-123"
        );
        assert_eq!(facts.current_tier.as_deref(), Some("free"));
        assert_eq!(facts.paid_tier.as_deref(), Some("pro"));
        assert_eq!(facts.region.as_deref(), Some("us"));
        let calls = peer.await.unwrap();
        assert_eq!(strict(&calls[1].body).unwrap()["tierId"], "free");
        assert_eq!(
            strict(&calls[3].body).unwrap()["cloudaicompanionProject"],
            "test-123"
        );
    }

    #[tokio::test]
    async fn second_read_must_confirm_the_same_project_and_eligibility() {
        for second in [
            json!({"projectId":"other-project"}),
            json!({"projectId":"test-123","eligible":false}),
            json!({"projectId":"test-123","project":"other-project"}),
        ] {
            let (http, peer) = auth_fixture::peer(vec![
                (HOST, LOAD, 200, json!({"projectId":"test-123"})),
                (HOST, LOAD, 200, second),
            ])
            .await;
            let result =
                load_project(&http, "fixture", "source", true, &mut Profile::default()).await;
            assert!(result.is_err());
            assert_eq!(peer.await.unwrap().len(), 2);
        }
    }

    #[test]
    fn invalid_operations_and_denials_fail_closed() {
        for bad in [
            "https://other.invalid/operations/1",
            "../operations/1",
            "operations/x?y",
            "operations/%2F",
            "v1internal//operations/1",
            "operations/..",
        ] {
            assert!(operation(&json!({"name":bad})).is_err());
        }
        for denied in [
            json!({"projectValidationError":{}}),
            json!({"ineligibleTiers":[{}]}),
            json!({"eligible":"false"}),
            json!({"currentTier":{"id":"free"},"ineligibleTiers":[{"tierId":"free"}]}),
        ] {
            assert!(observe(&denied, &mut Profile::default()).is_err());
        }
    }
}
