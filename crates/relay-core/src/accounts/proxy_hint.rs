use serde::{Deserialize, Serialize};

/// Display-only metadata. A country comes from a proxy check, not OAuth.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum AccountProxyHint {
    LastSignIn {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        country_code: Option<String>,
    },
    CheckedProxy {
        country_code: String,
    },
}

impl AccountProxyHint {
    pub fn normalized(&self) -> Option<Self> {
        match self {
            Self::LastSignIn { country_code } => Some(Self::LastSignIn {
                country_code: country_code.as_deref().and_then(normalize_country_code),
            }),
            Self::CheckedProxy { country_code } => Some(Self::CheckedProxy {
                country_code: normalize_country_code(country_code)?,
            }),
        }
    }
}

pub fn normalize_country_code(code: &str) -> Option<String> {
    if code.len() != 2 || !code.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return None;
    }
    let code = code.to_ascii_uppercase();
    (!matches!(code.as_str(), "XX" | "ZZ")).then_some(code)
}
