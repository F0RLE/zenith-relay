use ring::{digest, hmac};
use serde_json::Value;

#[derive(Clone, Copy)]
struct TokenDigest([u8; 32]);

impl TokenDigest {
    fn interaction(id: &str, checkpoint: Option<&str>, calls: &[(&str, &str)]) -> Option<Self> {
        if !crate::is_ascii_token(id, 4096)
            || checkpoint.is_some_and(|t| {
                t.is_empty()
                    || t.len() > 64 * 1024
                    || t.trim() != t
                    || t.chars().any(char::is_control)
            })
        {
            return None;
        }
        crate::json_fingerprint::sha256(&("interaction-hop-v1", id, checkpoint, calls))
            .ok()
            .map(Self)
    }

    fn from_opaque(token: &str) -> Self {
        let mut hash = digest::Context::new(&digest::SHA256);
        if let Some(body) = base64_body(token) {
            // The SDK sends URL-safe base64. Compare spellings without decoding
            // the token or changing the bytes forwarded to the provider.
            hash.update(b"base64\0");
            let mut normalized = [0; 256];
            for chunk in body.chunks(normalized.len()) {
                for (out, byte) in normalized.iter_mut().zip(chunk) {
                    *out = match byte {
                        b'+' => b'-',
                        b'/' => b'_',
                        byte => *byte,
                    };
                }
                hash.update(&normalized[..chunk.len()]);
            }
        } else {
            hash.update(b"literal\0");
            hash.update(token.as_bytes());
        }
        Self(hash.finish().as_ref().try_into().unwrap())
    }
}

fn base64_body(token: &str) -> Option<&[u8]> {
    let body = token.trim_end_matches('=').as_bytes();
    // A canonical final sextet has zero unused bits.
    let padding = match (body.len() % 4, *body.last()?) {
        (0, _) => 0,
        (2, b'A' | b'Q' | b'g' | b'w') => 2,
        (3, last) if b"AEIMQUYcgkosw048".contains(&last) => 1,
        _ => return None,
    };
    let supplied_padding = token.len() - body.len();
    if supplied_padding != 0 && supplied_padding != padding {
        return None;
    }
    let (mut standard, mut url_safe) = (false, false);
    for &byte in body {
        match byte {
            b'+' | b'/' => standard = true,
            b'-' | b'_' => url_safe = true,
            byte if byte.is_ascii_alphanumeric() => (),
            _ => return None,
        }
    }
    (!(standard && url_safe)).then_some(body)
}

#[derive(Clone, Copy)]
pub struct HostedGeminiToken {
    digest: TokenDigest,
    pub exhausted: bool,
}

impl HostedGeminiToken {
    pub(super) fn interaction(value: &Value) -> Option<Self> {
        let resource = crate::protocol::interactions::resource(value);
        let id = resource["id"]
            .as_str()
            .or_else(|| resource["interaction_id"].as_str())?;
        let mut calls = Vec::new();
        let checkpoint = match resource["status"].as_str()? {
            "requires_continuation" | "incomplete" => {
                Some(resource["continuation_token"].as_str()?)
            }
            "completed" => None,
            "requires_action" => {
                for call in crate::protocol::interactions::output(resource)?
                    .as_array()?
                    .iter()
                    .filter(|v| v["type"] == "function_call")
                {
                    calls.push((call["id"].as_str()?, call["name"].as_str()?));
                }
                if calls.is_empty() || calls.len() > 64 {
                    return None;
                }
                None
            }
            _ => return None,
        };
        Some(Self {
            digest: TokenDigest::interaction(id, checkpoint, &calls)?,
            exhausted: false,
        })
    }

    pub(super) fn from_response(value: &Value) -> Option<Self> {
        let [candidate] = value["candidates"].as_array()?.as_slice() else {
            return None;
        };
        let exhausted = match candidate["finishReason"].as_str()? {
            "CONTINUATION" => false,
            "MAX_TOKENS" => true,
            _ => return None,
        };
        let token = candidate["continuationToken"].as_str()?;
        (!token.is_empty()).then(|| Self {
            digest: TokenDigest::from_opaque(token),
            exhausted,
        })
    }
}

/// A key-scoped commitment to the original Gemini context. Neither prompts nor
/// upstream tokens need to survive the request.
#[derive(Clone, Copy)]
pub struct HostedGeminiContinuation {
    namespace: [u8; 32],
    resume: Option<TokenDigest>,
}

impl HostedGeminiContinuation {
    // The database pins this commitment to the purchased inventory item and
    // authority epoch. A call result must match the whole ordered call group.
    pub(super) fn interaction(value: &Value, dialog: [u8; 32], key: &hmac::Key) -> Option<Self> {
        let mut mac = hmac::Context::with_key(key);
        mac.update(b"hosted-ultra-stored-interaction-v1\0");
        mac.update(&dialog);
        mac.update(value["model"].as_str()?.as_bytes());
        let resume = if let Some(id) = value["previous_interaction_id"].as_str() {
            let mut calls = Vec::new();
            if let Some(results) = value["input"].as_array() {
                for result in results {
                    calls.push((result["call_id"].as_str()?, result["name"].as_str()?));
                }
            }
            Some(TokenDigest::interaction(
                id,
                value["continuation_token"].as_str(),
                &calls,
            )?)
        } else {
            None
        };
        Some(Self {
            namespace: mac.sign().as_ref().try_into().ok()?,
            resume,
        })
    }

    pub(super) fn new(model: &str, value: &Value, key: &hmac::Key) -> Option<Self> {
        let (context, config) = crate::gateway::continuation::gemini::context_digest(value)?;
        let mut mac = hmac::Context::with_key(key);
        mac.update(b"gemini-continuation-context-v1\0");
        mac.update(&context);
        mac.update(&config);
        mac.update(model.as_bytes());
        Some(Self {
            namespace: mac.sign().as_ref().try_into().unwrap(),
            resume: value["continuationToken"]
                .as_str()
                .map(TokenDigest::from_opaque),
        })
    }

    pub fn bind(self, token: HostedGeminiToken) -> [u8; 32] {
        self.fingerprint(token.digest)
    }

    fn fingerprint(self, token: TokenDigest) -> [u8; 32] {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.namespace);
        hmac::sign(&key, &token.0).as_ref().try_into().unwrap()
    }

    pub fn resume_key(self) -> Option<[u8; 32]> {
        self.resume.map(|token| self.fingerprint(token))
    }
}

#[cfg(test)]
mod tests {
    use super::TokenDigest;

    #[test]
    fn token_digest_matches_equivalent_sdk_base64_only() {
        let digest = |token| TokenDigest::from_opaque(token).0;
        for equivalent in ["/+4", "_-4=", "_-4"] {
            assert_eq!(digest("/+4="), digest(equivalent));
        }
        for distinct in ["/+0=", "/+5=", "/+4==", "_+4=", "/+4=\n"] {
            assert_ne!(digest("/+4="), digest(distinct));
        }
        assert_ne!(digest("/+5="), digest("_-5="));
        assert_ne!(digest("opaque/+!"), digest("opaque_-!"));
    }
}
