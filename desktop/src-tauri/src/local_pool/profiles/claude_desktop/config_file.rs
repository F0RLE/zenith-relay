use serde::Serialize;
use serde_json::{Map, Value};
use std::{fs, io, path::Path};

pub(super) const MAX_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const PROXY_URL_FIELD: &str = "egressProxyUrl";
pub(crate) const PROXY_FIELDS: [&str; 2] = [PROXY_URL_FIELD, "egressProxyPacUrl"];

pub(crate) fn check_path(path: &Path) -> io::Result<()> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) if crate::files::is_link_or_reparse_point(&metadata) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "linked profile path",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(crate) fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    check_path(path)?;
    match crate::files::read_regular_file_bounded(path, MAX_BYTES) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn serialize(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "profile size limit exceeded",
        ));
    }
    Ok(bytes)
}

pub(crate) fn copy_proxy_fields(profile: &Value) -> impl Iterator<Item = (String, Value)> {
    PROXY_FIELDS.into_iter().filter_map(move |key| {
        profile
            .get(key)
            .map(|value| (key.to_owned(), value.clone()))
    })
}

pub(crate) fn clear_proxy_fields(profile: &mut Map<String, Value>) {
    for key in PROXY_FIELDS {
        profile.remove(key);
    }
}
