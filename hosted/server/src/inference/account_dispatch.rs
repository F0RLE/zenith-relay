//! The vault secret never crosses the loopback socket. Bind the proof to
//! the exact normalized Responses body and the worker's single-use attempt.
use ring::hmac;
use uuid::Uuid;
use zenith_relay_core::gateway::hosted::{HostedBodyBinding, HostedTextRequest};

pub(super) const SECRET: &str = "relay-account-v1.";
pub(super) const PROOF: &str = "relay-send-v1.";
const IMAGE_PROOF: &str = "relay-image-v1.";

pub(crate) fn credential(master: &hmac::Key, source: Uuid) -> zeroize::Zeroizing<String> {
    let tag = hmac::sign(master, format!("dispatch\0{source}").as_bytes());
    zeroize::Zeroizing::new(format!("{SECRET}{}", hex::encode(tag.as_ref())))
}

pub(crate) fn sign(secret: &str, source: Uuid, attempt: Uuid, body: &[u8]) -> Option<String> {
    let request = HostedTextRequest::parse(&"/v1/responses".parse().ok()?, body)?;
    Some(proof(PROOF, secret, source, attempt, request.body()))
}

pub(super) fn sign_image(secret: &str, source: Uuid, request: Uuid, body: &[u8]) -> String {
    proof(IMAGE_PROOF, secret, source, request, body)
}

fn proof(prefix: &str, secret: &str, source: Uuid, attempt: Uuid, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let binding = HostedBodyBinding::from_bytes(body).commitment(&key);
    let data = format!(
        "{prefix}{source}.{attempt}.{}",
        hex::encode(binding.as_ref())
    );
    let signature = hmac::sign(&key, data.as_bytes());
    format!("{data}.{}", hex::encode(signature.as_ref()))
}

pub(crate) fn verify(master: &hmac::Key, proof: &str, body: &[u8]) -> Option<(Uuid, Uuid)> {
    verified(PROOF, master, proof, body)
}

pub(crate) fn verify_image(master: &hmac::Key, proof: &str, body: &[u8]) -> Option<(Uuid, Uuid)> {
    verified(IMAGE_PROOF, master, proof, body)
}

fn verified(prefix: &str, master: &hmac::Key, proof: &str, body: &[u8]) -> Option<(Uuid, Uuid)> {
    use subtle::ConstantTimeEq;
    let (data, signature) = proof.rsplit_once('.')?;
    let mut parts = data.strip_prefix(prefix)?.split('.');
    let source = parts.next()?.parse().ok()?;
    let attempt = parts.next()?.parse().ok()?;
    let binding = parts.next()?;
    if parts.next().is_some() || signature.len() != 64 || binding.len() != 64 {
        return None;
    }
    let key = hmac::Key::new(hmac::HMAC_SHA256, credential(master, source).as_bytes());
    hmac::verify(&key, data.as_bytes(), &hex::decode(signature).ok()?).ok()?;
    let expected = HostedBodyBinding::from_bytes(body).commitment(&key);
    if !bool::from(expected.as_ref().ct_eq(&hex::decode(binding).ok()?)) {
        return None;
    }
    Some((source, attempt))
}
