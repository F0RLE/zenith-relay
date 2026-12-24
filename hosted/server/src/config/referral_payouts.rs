use regex::{Regex, RegexBuilder};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize, de};
use sha3::{Digest, Keccak256};
use std::collections::HashSet;

#[derive(Clone, Default)]
pub(crate) struct PayoutMethods(Vec<PayoutMethod>);

#[derive(Clone)]
pub(crate) struct PayoutMethod {
    pub(crate) terms: PayoutTerms,
    format: Address,
    custom: Option<Regex>,
}

#[derive(Clone, Serialize)]
pub(crate) struct PayoutTerms {
    pub(crate) code: String,
    asset: String,
    network: String,
    decimals: u8,
    usd_per_asset_micro_usd: String,
    fee_micro_usd: String,
    fee_payer: FeePayer,
    pub(crate) revision: String,
}

#[derive(Clone, Copy, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Address {
    Tron,
    Evm,
    Solana,
    Bitcoin,
    Litecoin,
    Custom,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FeePayer {
    Operator,
    Recipient,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    preset: Option<String>,
    code: Option<String>,
    asset: Option<String>,
    network: Option<String>,
    address_format: Option<Address>,
    address_pattern: Option<String>,
    decimals: Option<u8>,
    usd_per_asset_micro_usd: Option<i64>,
    fee_micro_usd: i64,
    fee_payer: FeePayer,
}

type Preset = (&'static str, &'static str, Address, u8, bool);

fn preset(code: &str) -> Option<Preset> {
    use Address::*;
    Some(match code {
        "usdt-tron" => ("USDT", "Tron (TRC20)", Tron, 6, true),
        "usdt-ethereum" => ("USDT", "Ethereum (ERC20)", Evm, 6, true),
        "usdt-solana" => ("USDT", "Solana", Solana, 6, true),
        "usdt-avalanche" => ("USDT", "Avalanche C-Chain", Evm, 6, true),
        "usdc-ethereum" => ("USDC", "Ethereum (ERC20)", Evm, 6, true),
        "usdc-solana" => ("USDC", "Solana", Solana, 6, true),
        "usdc-base" => ("USDC", "Base", Evm, 6, true),
        "usdc-arbitrum" => ("USDC", "Arbitrum One", Evm, 6, true),
        "usdc-polygon" => ("USDC", "Polygon PoS", Evm, 6, true),
        "usdc-avalanche" => ("USDC", "Avalanche C-Chain", Evm, 6, true),
        "btc-bitcoin" => ("BTC", "Bitcoin", Bitcoin, 8, false),
        "ltc-litecoin" => ("LTC", "Litecoin", Litecoin, 8, false),
        "eth-ethereum" => ("ETH", "Ethereum", Evm, 18, false),
        "sol-solana" => ("SOL", "Solana", Solana, 9, false),
        "bnb-bsc" => ("BNB", "BNB Smart Chain", Evm, 18, false),
        "trx-tron" => ("TRX", "Tron", Tron, 6, false),
        _ => return None,
    })
}

pub(crate) fn valid_method_code(code: &str) -> bool {
    (2..=48).contains(&code.len())
        && !matches!(code, "api" | "card" | "usdt")
        && code.as_bytes()[0].is_ascii_lowercase()
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(crate) fn valid_wallet_text(address: &str) -> bool {
    (8..=160).contains(&address.len())
        && address.as_bytes()[0].is_ascii_alphanumeric()
        && address
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

impl<'de> Deserialize<'de> for PayoutMethods {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let rows = Vec::<Settings>::deserialize(deserializer)?;
        if rows.len() > 32 {
            return Err(de::Error::custom("too many referral payout methods"));
        }
        let methods = rows
            .into_iter()
            .map(|row| {
                PayoutMethod::configured(row)
                    .ok_or_else(|| de::Error::custom("invalid referral payout method"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let keys = methods
            .iter()
            .map(|m| &m.terms.code)
            .collect::<HashSet<_>>();
        let routes = methods
            .iter()
            .map(|m| (&m.terms.asset, m.terms.network.to_ascii_lowercase()))
            .collect::<HashSet<_>>();
        if keys.len() != methods.len() || routes.len() != methods.len() {
            return Err(de::Error::custom("duplicate referral payout method"));
        }
        Ok(Self(methods))
    }
}

impl PayoutMethods {
    pub(crate) fn terms(&self) -> impl Iterator<Item = &PayoutTerms> {
        self.0.iter().map(|method| &method.terms)
    }

    pub(crate) fn get(&self, code: &str, revision: &str) -> Option<&PayoutMethod> {
        self.0
            .iter()
            .find(|m| m.terms.code == code && m.terms.revision == revision)
    }
}

impl PayoutMethod {
    fn configured(s: Settings) -> Option<Self> {
        let (code, asset, network, format, decimals, rate) = if let Some(code) = s.preset {
            if s.code.is_some()
                || s.asset.is_some()
                || s.network.is_some()
                || s.address_format.is_some()
                || s.decimals.is_some()
            {
                return None;
            }
            let (asset, network, format, decimals, usd) = preset(&code)?;
            let rate = s.usd_per_asset_micro_usd.or(usd.then_some(1_000_000))?;
            (code, asset.into(), network.into(), format, decimals, rate)
        } else {
            (
                s.code?,
                s.asset?,
                s.network?,
                s.address_format?,
                s.decimals?,
                s.usd_per_asset_micro_usd?,
            )
        };
        if !valid_method_code(&code)
            || !(2..=12).contains(&asset.len())
            || !asset.as_bytes()[0].is_ascii_uppercase()
            || !asset
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            || !(1..=40).contains(&network.len())
            || network.trim() != network
            || !network.as_bytes()[0].is_ascii_alphanumeric()
            || !network
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" .()/_-".contains(&b))
            || decimals > 18
            || rate <= 0
            || !(0..50_000_000).contains(&s.fee_micro_usd)
            || s.fee_micro_usd % 10_000 != 0
        {
            return None;
        }
        let custom = match (format, &s.address_pattern) {
            (Address::Custom, Some(pattern)) if (1..=256).contains(&pattern.len()) => Some(
                RegexBuilder::new(&format!(r"\A(?:{pattern})\z"))
                    .size_limit(65_536)
                    .build()
                    .ok()?,
            ),
            (Address::Custom, _) | (_, Some(_)) => return None,
            (_, None) => None,
        };
        let mut terms = PayoutTerms {
            code,
            asset,
            network,
            decimals,
            usd_per_asset_micro_usd: rate.to_string(),
            fee_micro_usd: s.fee_micro_usd.to_string(),
            fee_payer: s.fee_payer,
            revision: String::new(),
        };
        let encoded =
            serde_json::to_vec(&("referral-payout-v1", &terms, format, s.address_pattern)).ok()?;
        terms.revision = hex::encode(digest(&SHA256, &encoded).as_ref());
        Some(Self {
            terms,
            format,
            custom,
        })
    }

    pub(crate) fn accepts(&self, address: &str) -> bool {
        valid_wallet_text(address)
            && match self.format {
                Address::Evm => evm(address),
                Address::Tron => checked_base58(address, &[0x41]),
                Address::Solana => bs58::decode(address)
                    .into_vec()
                    .is_ok_and(|bytes| bytes.len() == 32 && bytes.iter().any(|b| *b != 0)),
                Address::Bitcoin => segwit(address, "bc") || checked_base58(address, &[0x00, 0x05]),
                Address::Litecoin => {
                    segwit(address, "ltc") || checked_base58(address, &[0x30, 0x32])
                }
                Address::Custom => self
                    .custom
                    .as_ref()
                    .is_some_and(|pattern| pattern.is_match(address)),
            }
    }
}

fn evm(address: &str) -> bool {
    let Some(hex) = address.strip_prefix("0x") else {
        return false;
    };
    if hex.len() != 40
        || !hex.bytes().all(|b| b.is_ascii_hexdigit())
        || hex.bytes().all(|b| b == b'0')
    {
        return false;
    }
    if !hex.bytes().any(|b| b.is_ascii_lowercase()) || !hex.bytes().any(|b| b.is_ascii_uppercase())
    {
        return true;
    }
    let hash = Keccak256::digest(hex.to_ascii_lowercase());
    hex.bytes().enumerate().all(|(i, b)| {
        let nibble = if i % 2 == 0 {
            hash[i / 2] >> 4
        } else {
            hash[i / 2] & 15
        };
        !b.is_ascii_alphabetic() || (b.is_ascii_uppercase() == (nibble >= 8))
    })
}

fn checked_base58(address: &str, versions: &[u8]) -> bool {
    let Ok(bytes) = bs58::decode(address).into_vec() else {
        return false;
    };
    bytes.len() == 25
        && versions.contains(&bytes[0])
        && bytes[1..21].iter().any(|b| *b != 0)
        && bytes[21..] == digest(&SHA256, digest(&SHA256, &bytes[..21]).as_ref()).as_ref()[..4]
}

fn segwit(address: &str, mainnet: &str) -> bool {
    bech32::segwit::decode(address).is_ok_and(|(hrp, _, program)| {
        hrp.as_str().eq_ignore_ascii_case(mainnet) && program.iter().any(|b| *b != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opt_in_and_quote_revision_cover_fee_rate_and_address_policy() {
        let row = |fee: i64, payer: &str| {
            format!(
                "\n[[referral_payouts]]\npreset = 'usdt-tron'\nfee_micro_usd = {fee}\nfee_payer = '{payer}'\n"
            )
        };
        let parse = |text: &str| {
            crate::config::Config::parse(&format!(
                "{}\n{text}",
                include_str!("../../config.example.toml")
            ))
        };
        assert_eq!(parse("").unwrap().referral_payouts.terms().count(), 0);
        let a = row(3_000_000, "recipient");
        let first = parse(a.as_str()).unwrap();
        let second = parse(row(3_000_000, "operator").as_str()).unwrap();
        let revision = &first.referral_payouts.0[0].terms.revision;
        assert_ne!(revision, &second.referral_payouts.0[0].terms.revision);
        assert!(second.referral_payouts.get("usdt-tron", revision).is_none());
        assert!(parse(row(1, "operator").as_str()).is_err());
        assert!(parse(format!("{a}{a}").as_str()).is_err());
        assert!(parse(a.replace("usdt-tron", "btc-bitcoin").as_str()).is_err());
        let fixed_rate = format!(
            "{}\nusd_per_asset_micro_usd = 95000000000",
            a.replace("usdt-tron", "btc-bitcoin")
        );
        assert!(parse(fixed_rate.as_str()).is_ok());
        let custom = r#"
            [[referral_payouts]]
            code = "my-token"
            asset = "TOKEN"
            network = "Custom chain"
            address_format = "custom"
            address_pattern = 'acct[A-Z0-9]{8}'
            decimals = 8
            usd_per_asset_micro_usd = 42000000
            fee_micro_usd = 0
            fee_payer = "recipient"
        "#;
        let config = parse(custom).unwrap();
        assert!(config.referral_payouts.0[0].accepts("acctASM28DN3"));
        assert!(!config.referral_payouts.0[0].accepts("notacctASM28DN3"));
    }

    #[test]
    fn address_formats_check_chain_prefix_checksum_and_exact_length() {
        let tron = "TDp4x8kCJ6aHz8wnqZgkaVQAm2ajH1og3L";
        assert!(checked_base58(tron, &[0x41]));
        assert!(!checked_base58(
            "TDp4x8kCJ6aHz8wnqZgkaVQAm2ajH1og3M",
            &[0x41]
        ));
        assert!(!checked_base58(tron, &[0x00, 0x05]));
        assert!(evm("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"));
        assert!(!evm("0x5AAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"));
        assert!(!evm("0x0000000000000000000000000000000000000000"));
        assert!(segwit("bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4", "bc"));
        assert!(!segwit("bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4", "ltc"));
        assert!(!valid_wallet_text(" acctABCD1234"));
        assert!(!valid_wallet_text("acctABCD\u{202e}1234"));
    }
}
