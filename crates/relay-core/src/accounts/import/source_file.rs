use super::{ImportError, ImportErrorCode};
use std::borrow::Cow;

pub(super) struct ImportSourceFile<'a> {
    name: Option<Cow<'a, str>>,
    stabilize: bool,
}

impl<'a> ImportSourceFile<'a> {
    pub(super) fn new(name: Option<&'a str>, stabilize: bool) -> Result<Self, ImportError> {
        Ok(Self {
            name: validate_name(name)?.map(Cow::Borrowed),
            stabilize,
        })
    }

    pub(super) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub(super) fn preview_name(&mut self, redact: impl Fn(&str) -> String) -> Option<String> {
        let name = self.name.as_deref()?;
        let redacted = redact(name);
        // Snapshots use the first row's redacted basename as the seed for row IDs.
        if std::mem::take(&mut self.stabilize) && redacted != name {
            let preview = redact(&redacted);
            self.name = Some(Cow::Owned(redacted));
            Some(preview)
        } else {
            Some(redacted)
        }
    }

    pub(super) fn snapshot_name(self) -> Result<Option<String>, ImportError> {
        if self.stabilize {
            return Ok(None);
        }
        if let Some(Cow::Owned(name)) = &self.name {
            let _ = validate_name(Some(name))?;
        }
        Ok(self.name.map(Cow::into_owned))
    }
}

fn validate_name(name: Option<&str>) -> Result<Option<&str>, ImportError> {
    let name = name.map(str::trim);
    if name.is_some_and(|name| {
        name.is_empty()
            || name.len() > 128
            || matches!(name, "." | "..")
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control)
    }) {
        return Err(ImportError::new(
            ImportErrorCode::InvalidSourceFile,
            "source file name is unsafe",
        ));
    }
    Ok(name)
}
