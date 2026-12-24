//! Private worker → control handoff. Never forward arbitrary Images options,
//! remote URLs, a customer credential or the caller's HTTP headers.
use super::{Action, Generation, InputImage, Preset, wire};
use serde::Deserialize;
use serde_json::json;
use zenith_relay_core::{is_hosted_model_id, is_image_model_id};

pub(crate) const PATH: &str = "/v1/account-image";
pub(crate) const MAX_BYTES: usize = InputImage::MAX_BYTES.div_ceil(3) * 4 + 64 * 1024;

pub(crate) fn image_id(id: &str) -> bool {
    is_hosted_model_id(id) && is_image_model_id(id)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handoff {
    input: Generation,
    image: Option<String>,
}

pub(super) fn prepare(
    client: &reqwest::Client,
    endpoint: &str,
    input: &Generation,
    reference: Option<&InputImage>,
) -> Option<reqwest::Request> {
    client
        .post(format!("{endpoint}/account-image"))
        .timeout(wire::DEADLINE)
        .json(&json!({"input":input,"image":reference.map(InputImage::data_url)}))
        .build()
        .ok()
}

pub(crate) struct Native {
    pub model: String,
    pub action: Action,
    pub preset: Preset,
    pub body: Vec<u8>,
}

pub(crate) fn parse(raw: &[u8]) -> Option<Native> {
    let Handoff { input, image } = serde_json::from_slice(raw).ok()?;
    if !image_id(&input.model) || !input.valid_prompt() {
        return None;
    }
    let action = if let Some(url) = &image {
        let (prefix, data) = url.split_once(',')?;
        if !matches!(prefix, "data:image/png;base64" | "data:image/jpeg;base64")
            || data.is_empty()
            || data.len() > InputImage::MAX_BYTES.div_ceil(3) * 4
            || !data
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        {
            return None;
        }
        Action::Edit
    } else {
        Action::Generate
    };
    let body = wire::gpt_request(&input.model, &input.prompt, input.preset, image);
    Some(Native {
        model: input.model,
        preset: input.preset,
        action,
        body: serde_json::to_vec(&body).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::account_dispatch;
    use ring::hmac;
    use serde_json::Value;
    use uuid::Uuid;

    #[test]
    fn handoff_is_bound_to_one_image_request_and_never_accepts_a_remote_reference() {
        let master = hmac::Key::new(hmac::HMAC_SHA256, &[25; 32]);
        let (source, id) = (Uuid::new_v4(), Uuid::new_v4());
        let secret = account_dispatch::credential(&master, source);
        let model = zenith_relay_core::IMAGE_API_MODEL;
        let input = Generation {
            model: model.into(),
            prompt: "fixture".into(),
            preset: Preset::Portrait,
        };
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for image in [None, Some(InputImage::probe().unwrap())] {
            let request = prepare(
                &client,
                "https://127.0.0.1:14749/v1",
                &input,
                image.as_ref(),
            )
            .unwrap();
            assert_eq!(request.url().path(), PATH);
            let raw = request.body().unwrap().as_bytes().unwrap();
            let proof = account_dispatch::sign_image(&secret, source, id, raw);
            assert_eq!(
                account_dispatch::verify_image(&master, &proof, raw),
                Some((source, id))
            );
            assert!(account_dispatch::verify_image(&master, &proof, b"{}").is_none());
            assert!(account_dispatch::verify(&master, &proof, raw).is_none());
            let native = parse(raw).unwrap();
            assert_eq!(native.action.is_generation(), image.is_none());
            let body: Value = serde_json::from_slice(&native.body).unwrap();
            assert_eq!(body["model"], model);
            assert_eq!(body["size"], "1024x1536");
            assert_eq!(body["n"], 1);
            assert_eq!(
                body["images"][0]["image_url"].as_str(),
                image.map(|i| i.data_url()).as_deref()
            );
        }
        for bad in [
            json!({"input":input,"image":"https://example.invalid/test.png"}),
            json!({"input":input,"image":"data:image/svg+xml;base64,YQ=="}),
            json!({"input":input,"n":2}),
            json!({"input":{"model":"fixture-text","prompt":"fixture"}}),
        ] {
            assert!(parse(&serde_json::to_vec(&bad).unwrap()).is_none());
        }
    }
}
