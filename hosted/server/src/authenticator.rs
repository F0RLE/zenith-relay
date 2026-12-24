use qrcodegen::{QrCode, QrCodeEcc};
use serde::Serialize;
use totp_rs::{Builder, Totp};
use url::Url;
use zenith_relay_vault_envelope::Envelope;
use zeroize::Zeroizing;

pub(crate) const SEED_BYTES: usize = 20;
const DIGITS: u8 = 6;
const STEP_SECONDS: u64 = 30;

fn builder(seed: &[u8; SEED_BYTES]) -> Builder {
    Builder::new()
        .with_secret(*seed)
        .with_digits(DIGITS)
        .with_skew(0)
        .with_step_duration(STEP_SECONDS)
}

pub(crate) fn verifier(seed: &[u8; SEED_BYTES]) -> Option<Totp> {
    builder(seed).build().ok()
}

pub(crate) fn open_verifier(key: &[u8; 32], context: &[u8], sealed: &[u8]) -> Option<Totp> {
    let seed = Envelope::Hosted(context).open(key, sealed).ok()?;
    verifier(seed.as_slice().try_into().ok()?)
}

pub(crate) fn enrollment(
    origin: &str,
    seed: &[u8; SEED_BYTES],
    name: &str,
    owner: bool,
) -> Option<Totp> {
    let url = Url::parse(origin).ok()?;
    let mut account = url.host_str()?.replace(':', "-");
    if owner {
        account.push_str(" (admin)");
    }
    builder(seed)
        .with_account_name(account)
        .with_issuer(Some(name.replace(':', "：")))
        .build()
        .ok()
}

pub(crate) fn is_code(code: &str) -> bool {
    code.len() == usize::from(DIGITS) && code.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn verified_step(totp: &Totp, code: &str, seconds: u64) -> Option<i64> {
    if !is_code(code) {
        return None;
    }
    let current = seconds / STEP_SECONDS;
    // Use the latest match if adjacent windows produce the same code.
    let mut matched = None;
    for step in current.saturating_sub(1)..=current + 1 {
        if totp.check(code, step * STEP_SECONDS).is_some() {
            matched = Some(step as i64);
        }
    }
    matched
}

#[derive(Serialize)]
pub(crate) struct Qr {
    size: i32,
    modules: String,
}

pub(crate) fn qr(totp: &Totp) -> Option<Qr> {
    let uri = Zeroizing::new(totp.to_url().ok()?);
    let qr = QrCode::encode_text(&uri, QrCodeEcc::Medium).ok()?;
    let size = qr.size();
    let modules = (0..size)
        .flat_map(|y| (0..size).map(move |x| (x, y)))
        .map(|(x, y)| if qr.get_module(x, y) { '1' } else { '0' })
        .collect();
    Some(Qr { size, modules })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_code_is_accepted_only_in_the_adjacent_steps() {
        let totp = verifier(b"12345678901234567890").unwrap();
        for seconds in [0, 30, 59, 60, 89] {
            assert_eq!(verified_step(&totp, "287082", seconds), Some(1));
        }
        assert_eq!(verified_step(&totp, "287082", 90), None);
        for code in [" 287082", "28708", "２８７０８２"] {
            assert_eq!(verified_step(&totp, code, 59), None);
        }
    }

    #[test]
    fn sealed_verifier_requires_the_original_context_and_seed_length() {
        let key = [3; 32];
        let context = b"synthetic-factor";
        let envelope = Envelope::Hosted(context);
        let sealed = envelope.seal(&key, b"12345678901234567890").unwrap();
        let totp = open_verifier(&key, context, &sealed).unwrap();
        assert_eq!(verified_step(&totp, "287082", 59), Some(1));
        assert!(open_verifier(&key, b"another-factor", &sealed).is_none());
        let short_seed = envelope.seal(&key, &[0; SEED_BYTES - 1]).unwrap();
        assert!(open_verifier(&key, context, &short_seed).is_none());
    }

    #[test]
    fn enrollment_preserves_distinct_labels_and_qr_shape() {
        let origin = "https://relay.example:1441";
        let seed = b"12345678901234567890";
        let mut previous = None;
        for (owner, account) in [(true, "relay.example (admin)"), (false, "relay.example")] {
            let totp = enrollment(origin, seed, "Линия: API", owner).unwrap();
            assert_eq!(totp.issuer(), Some("Линия： API"));
            assert_eq!(totp.account_name(), account);
            assert_eq!(verified_step(&totp, "287082", 59), Some(1));
            let value = serde_json::to_value(qr(&totp).unwrap()).unwrap();
            let size = value["size"].as_u64().unwrap() as usize;
            let modules = value["modules"].as_str().unwrap();
            assert!(size >= 21);
            assert_eq!(modules.len(), size * size);
            assert!(modules.bytes().all(|b| matches!(b, b'0' | b'1')));
            assert_ne!(previous.as_ref(), Some(&value));
            previous = Some(value);
        }
    }
}
