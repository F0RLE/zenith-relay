use super::ConnectionError;
use crate::local_pool::profiles::claude_desktop::{self, config_file};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use url::{Host, Url};

type Fields = Map<String, Value>;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum RecordState {
    Applied,
    PendingWrite,
    Changed,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Record {
    pub(super) proxy_id: Option<String>,
    library: PathBuf,
    profile_id: String,
    original: Fields,
    pub(super) previous: Fields,
    pub(super) applied: Fields,
    pub(super) pending: bool,
}

impl Record {
    pub(super) fn matches_endpoint(&self, url: &str) -> bool {
        let applied = self
            .applied
            .get(config_file::PROXY_URL_FIELD)
            .and_then(Value::as_str);
        endpoint(url).is_ok_and(|url| applied == Some(url.as_str()))
    }

    pub(crate) fn valid(&self) -> bool {
        self.proxy_id
            .as_deref()
            .is_none_or(crate::local_pool::accounts::proxy::is_proxy_id)
            && self.library.is_absolute()
            && is_native_profile_id(&self.profile_id)
            && [&self.original, &self.previous, &self.applied]
                .into_iter()
                .all(valid_fields)
    }

    fn state_for(&self, fields: &Fields) -> RecordState {
        if fields == &self.applied {
            RecordState::Applied
        } else if self.pending && fields == &self.previous {
            RecordState::PendingWrite
        } else {
            RecordState::Changed
        }
    }
}

pub(super) struct Config {
    library: PathBuf,
    profile_id: String,
    meta: Vec<u8>,
    bytes: Vec<u8>,
    value: Value,
}

pub(super) fn endpoint(raw: &str) -> Result<String, ConnectionError> {
    if raw.len() > 2048 {
        return Err(ConnectionError::Unsupported);
    }
    let url = Url::parse(raw).map_err(|_| ConnectionError::Unavailable)?;
    if zenith_relay_core::url_has_userinfo(&url) {
        return Err(ConnectionError::AuthUnsupported);
    }
    if !url.port_or_known_default().is_some_and(|port| port > 0)
        || !matches!(url.scheme(), "http" | "https")
        || !matches!(url.path(), "" | "/")
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.host().is_some_and(|host| match host {
            Host::Domain(domain) => domain
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')),
            Host::Ipv4(_) | Host::Ipv6(_) => true,
        })
    {
        return Err(ConnectionError::Unsupported);
    }
    Ok(url.to_string())
}

pub(super) fn resolve() -> Result<Option<Config>, ConnectionError> {
    if !super::super::claude_desktop::native_connection_support()
        || std::env::var_os("CLAUDE_USER_DATA_DIR").is_some()
    {
        return Ok(None);
    }
    let library =
        claude_desktop::paths::config_library().map_err(|_| ConnectionError::Unavailable)?;
    Config::load(&library)
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, ConnectionError> {
    config_file::read(path).map_err(|_| ConnectionError::Unavailable)
}

fn parse(bytes: &[u8]) -> Result<Value, ConnectionError> {
    let value: Value = zenith_relay_core::bounded_json::from_slice(bytes)
        .map_err(|_| ConnectionError::Unavailable)?;
    if !value.is_object() {
        return Err(ConnectionError::Unavailable);
    }
    Ok(value)
}

fn is_native_profile_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id)
}

fn valid_fields(fields: &Fields) -> bool {
    fields.iter().all(|(key, value)| {
        config_file::PROXY_FIELDS.contains(&key.as_str())
            && (value.is_null()
                || value.as_str().is_some_and(|raw| {
                    raw.len() <= 2048
                        && Url::parse(raw).is_ok_and(|url| {
                            matches!(url.scheme(), "http" | "https")
                                && url.host().is_some()
                                && !zenith_relay_core::url_has_userinfo(&url)
                                && url.query().is_none()
                                && url.fragment().is_none()
                        })
                }))
    })
}

impl Config {
    pub(super) fn load(library: &Path) -> Result<Option<Self>, ConnectionError> {
        let Some(meta) = read(&library.join("_meta.json"))? else {
            return Ok(None);
        };
        let metadata = parse(&meta)?;
        // A bootstrap pointer or managed policy can supersede local settings.
        if metadata
            .get("hybridPointer")
            .is_some_and(|value| !value.is_null())
        {
            return Ok(None);
        }
        let Some(id) = metadata["appliedId"].as_str() else {
            return Ok(None);
        };
        if !is_native_profile_id(id) {
            return Err(ConnectionError::Unavailable);
        }
        let Some(bytes) = read(&library.join(format!("{id}.json")))? else {
            return Err(ConnectionError::Unavailable);
        };
        let value = parse(&bytes)?;
        if value
            .get("bootstrapUrl")
            .is_some_and(|value| !value.is_null())
        {
            return Ok(None);
        }
        Ok(Some(Self {
            library: library.into(),
            profile_id: id.to_owned(),
            meta,
            bytes,
            value,
        }))
    }

    fn fields(&self) -> Fields {
        config_file::copy_proxy_fields(&self.value).collect()
    }

    pub(super) fn permits_launch_proxy(&self) -> bool {
        self.fields().values().all(Value::is_null)
    }

    fn matches_target(&self, record: &Record) -> bool {
        self.library == record.library && self.profile_id == record.profile_id
    }

    pub(super) fn record_state(&self, record: &Record) -> Option<RecordState> {
        self.matches_target(record)
            .then(|| record.state_for(&self.fields()))
    }

    pub(super) fn externally_changed(&self, record: &Record) -> bool {
        self.record_state(record) == Some(RecordState::Changed)
    }

    pub(super) fn hash_into(&self, hash: &mut Sha256) {
        hash.update(self.library.as_os_str().as_encoded_bytes());
        hash.update(&self.meta);
        hash.update(&self.bytes);
    }

    pub(super) fn prepare(
        &self,
        record: Option<&Record>,
        proxy_id: Option<String>,
        endpoint: Option<String>,
    ) -> Result<Record, ConnectionError> {
        let fields = self.fields();
        if !valid_fields(&fields) {
            return Err(ConnectionError::AuthUnsupported);
        }
        if let Some(record) = record
            && (!record.valid()
                || !self.matches_target(record)
                || record.state_for(&fields) == RecordState::Changed)
        {
            return Err(ConnectionError::Changed);
        }
        let original = record.map_or_else(|| fields.clone(), |record| record.original.clone());
        let applied = endpoint.map_or_else(
            || original.clone(),
            |url| Map::from_iter([(config_file::PROXY_URL_FIELD.into(), Value::String(url))]),
        );
        Ok(Record {
            proxy_id,
            library: self.library.clone(),
            profile_id: self.profile_id.clone(),
            original,
            previous: fields,
            applied,
            pending: true,
        })
    }

    fn ensure_unchanged(&self, meta: &Path, path: &Path) -> Result<(), ConnectionError> {
        if read(meta)?.as_ref() != Some(&self.meta) || read(path)?.as_ref() != Some(&self.bytes) {
            return Err(ConnectionError::Changed);
        }
        Ok(())
    }

    pub(super) fn apply(
        &mut self,
        record: &Record,
        recovery_path: &Path,
    ) -> Result<(), ConnectionError> {
        let meta = self.library.join("_meta.json");
        let path = self.library.join(format!("{}.json", self.profile_id));
        self.ensure_unchanged(&meta, &path)?;
        let mut value = self.value.clone();
        let object = value.as_object_mut().ok_or(ConnectionError::Unavailable)?;
        config_file::clear_proxy_fields(object);
        object.extend(record.applied.clone());
        let bytes = config_file::serialize(&value).map_err(|_| ConnectionError::Unavailable)?;
        claude_desktop::record_native_connection_update(
            &self.library,
            recovery_path,
            &self.profile_id,
            &self.bytes,
            &bytes,
        )
        .map_err(|_| ConnectionError::Unavailable)?;
        self.ensure_unchanged(&meta, &path)?;
        crate::files::atomic_write_bytes(&path, &bytes)
            .map_err(|_| ConnectionError::Unavailable)?;
        if read(&path)?.as_ref() != Some(&bytes) || read(&meta)?.as_ref() != Some(&self.meta) {
            return Err(ConnectionError::Changed);
        }
        self.bytes = bytes;
        self.value = value;
        Ok(())
    }
}
