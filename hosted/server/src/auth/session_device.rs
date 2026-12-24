use axum::http::{HeaderMap, header};
use serde_json::{Value, json};

pub(crate) struct SessionDevice(Value);

impl SessionDevice {
    pub(crate) fn read(headers: &HeaderMap) -> Self {
        Self::from_headers(
            headers,
            std::env::var_os("ZENITH_RELAY_HOSTED_TRUST_SESSION_GEO").as_deref()
                == Some(std::ffi::OsStr::new("1")),
        )
    }

    fn from_headers(headers: &HeaderMap, trusted_geo: bool) -> Self {
        let agent = super::browser::one(headers, header::USER_AGENT.as_str())
            .filter(|value| value.len() <= 1024)
            .unwrap_or_default();
        let platform = if agent.contains("Android") {
            "android"
        } else if agent.contains("iPhone") || agent.contains("iPad") {
            "ios"
        } else if agent.contains("Windows") {
            "windows"
        } else if agent.contains("Macintosh") {
            "mac"
        } else if agent.contains("Linux") {
            "linux"
        } else {
            "unknown"
        };
        let browser =
            if agent.contains("Edg/") || agent.contains("EdgA/") || agent.contains("EdgiOS/") {
                "edge"
            } else if agent.contains("Firefox/") || agent.contains("FxiOS/") {
                "firefox"
            } else if agent.contains("Chrome/") || agent.contains("CriOS/") {
                "chrome"
            } else if agent.contains("Safari/") {
                "safari"
            } else {
                "unknown"
            };
        let country = trusted_geo
            .then(|| super::browser::one(headers, "cf-ipcountry"))
            .flatten()
            .filter(|value| {
                value.len() == 2 && value.bytes().all(|c| c.is_ascii_uppercase()) && *value != "XX"
            });
        let geo = |name| {
            country?;
            let value = zenith_relay_core::single_header(headers, name)?;
            let value = std::str::from_utf8(value.as_bytes()).ok()?.trim();
            (!value.is_empty()
                && value.len() <= 96
                && value
                    .chars()
                    .all(|c| c.is_alphabetic() || c.is_ascii_digit() || " .-’'".contains(c)))
            .then_some(value)
        };
        let mut device = json!({
            "platform":platform,"browser":browser,"country":country,
            "city":geo("cf-ipcity"),"region":geo("cf-region"),
        });
        if super::browser::one(headers, "x-relay-client") == Some("desktop") {
            device["client"] = json!("desktop");
        }
        Self(device)
    }

    pub(crate) async fn record(&self, pool: &sqlx::PgPool, tag: &ring::hmac::Tag, owner: bool) {
        let _ = sqlx::query("SELECT relay_hosted.record_profile_device($1,$2,$3)")
            .bind(tag.as_ref())
            .bind(owner)
            .bind(&self.0)
            .execute(pool)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_raw_agent_and_accepts_location_only_from_configured_ingress() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::USER_AGENT,
            "Windows Chrome/100 Edg/114".parse().unwrap(),
        );
        headers.insert("cf-ipcountry", "CA".parse().unwrap());
        headers.insert("cf-ipcity", "Toronto".parse().unwrap());
        headers.insert("cf-region", "Ontario".parse().unwrap());
        let device = SessionDevice::from_headers(&headers, false).0;
        assert_eq!(
            device,
            json!({"platform":"windows","browser":"edge","country":null,"city":null,"region":null})
        );
        assert_eq!(
            SessionDevice::from_headers(&headers, true).0["city"],
            "Toronto"
        );
        headers.append("cf-ipcity", "Ottawa".parse().unwrap());
        assert!(SessionDevice::from_headers(&headers, true).0["city"].is_null());
        headers.insert("cf-ipcountry", "XX".parse().unwrap());
        assert!(SessionDevice::from_headers(&headers, true).0["region"].is_null());
    }

    #[test]
    fn only_the_explicit_desktop_marker_distinguishes_relay_from_edge() {
        use axum::http::HeaderValue;

        let mut headers = HeaderMap::new();
        headers.insert(
            header::USER_AGENT,
            HeaderValue::from_static("Windows Chrome/100 Edg/114"),
        );
        let edge = SessionDevice::from_headers(&headers, false).0;
        headers.insert("x-relay-client", HeaderValue::from_static("other"));
        assert_eq!(SessionDevice::from_headers(&headers, false).0, edge);

        let desktop = HeaderValue::from_static("desktop");
        headers.insert("x-relay-client", desktop.clone());
        let mut marked = edge.clone();
        marked["client"] = json!("desktop");
        assert_eq!(SessionDevice::from_headers(&headers, false).0, marked);

        headers.append("x-relay-client", desktop);
        assert_eq!(SessionDevice::from_headers(&headers, false).0, edge);
    }
}
