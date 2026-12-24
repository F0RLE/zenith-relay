//! Synthetic issuer shared by OIDC verification tests. Never used at runtime.
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde_json::{Value, json};

pub(crate) fn keys() -> Value {
    json!({"keys":[{
        "kid":"synthetic","kty":"RSA","alg":"RS256","use":"sig","e":"AQAB",
        "n":"51zSyAmkFu7j50VJRPuFbSD6-gEQyLSQx14qseDE-U3NJcKuYA-Q5ejJrB7qfvRNz8ZuXvE5nFihe75wo0ZKp_BSQ6u2NT_djPLpS7N7qw4NCHvaAks_DBdTTkmSqdYRmeGp1rKrIPg4hbe58JeB23-q94M6PmK7Pj3ihUZCg-MjI-hvvv5J3t46r6-bHv78GvMa8KgMu_eIzO25eedcMlpMmy32x1bDR3JzuyhtcvyxixFJxHWBJsX6Iku1Ol7jn9iEvz3XHxqXf1f5redI5W6wnVE3k7NrW1mQI2fG3omVX0er4VIU8-HMhz4Jqp_uK4GcpT0_MMalwzI3Trf2iQ"
    }]})
}

pub(crate) fn sign(claims: &Value) -> String {
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("synthetic".into());
    let key = EncodingKey::from_rsa_pem(include_bytes!(
        "../providers/chatgpt/connector/oauth/siwc/test-key.pem"
    ))
    .unwrap();
    encode(&header, claims, &key).unwrap()
}
