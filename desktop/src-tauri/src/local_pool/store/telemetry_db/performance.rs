use super::*;

#[derive(Clone, Copy)]
pub(crate) struct PerformanceSample<'a> {
    pub name: &'a str,
    pub duration_ms: f64,
    pub context: Option<&'a str>,
}

impl PerformanceSample<'_> {
    fn validate(&self) -> Result<()> {
        if !valid_performance_name(self.name)
            || !self.duration_ms.is_finite()
            || !(0.0..=600_000.0).contains(&self.duration_ms)
            || self
                .context
                .is_some_and(|context| !zenith_relay_core::is_ascii_ref(context, 64))
            || !valid_command_context(self.name, self.context)
            || (self.name == "snapshot_lock_wait" && self.context != Some("store"))
        {
            return Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                "performance sample is invalid",
            ));
        }
        Ok(())
    }
}

fn valid_command_context(name: &str, context: Option<&str>) -> bool {
    if !matches!(name, "command_save" | "command_switch" | "command_refresh") {
        return true;
    }
    let Some((command, outcome)) = context.and_then(|context| context.split_once(':')) else {
        return false;
    };
    if !matches!(outcome, "ok" | "error")
        || !command.starts_with(|character: char| character.is_ascii_lowercase())
        || !command
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return false;
    }
    matches!(
        (name, command.split('_').next()),
        (
            "command_save",
            Some("create" | "update" | "save" | "set" | "rename" | "rotate")
        ) | (
            "command_switch",
            Some("apply" | "select" | "activate" | "switch")
        ) | ("command_refresh", Some("refresh"))
    )
}

impl TelemetryDb {
    pub async fn record_performance_async(
        self: &std::sync::Arc<Self>,
        name: String,
        duration_ms: f64,
        context: Option<String>,
        collect: impl Fn() -> bool + Send + 'static,
    ) -> Result<()> {
        PerformanceSample {
            name: &name,
            duration_ms,
            context: context.as_deref(),
        }
        .validate()?;
        if !collect() {
            return Ok(());
        }
        // Page-open timing arrives while Usage may own the same connection.
        // Neither the mutex wait nor SQLite's durable write may run on the UI
        // or async executor thread, even though the renderer does not await it.
        let database = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if collect() {
                database.record_performance(&name, duration_ms, context.as_deref())
            } else {
                Ok(())
            }
        })
        .await
        .map_err(|_| {
            LocalPoolError::new(ErrorCode::Io, "Performance sample write was interrupted")
        })?
    }

    pub fn record_performance(
        &self,
        name: &str,
        duration_ms: f64,
        context: Option<&str>,
    ) -> Result<()> {
        PerformanceSample {
            name,
            duration_ms,
            context,
        }
        .validate()?;
        self.connection
            .lock()
            .map_err(lock_error)?
            .execute(
                "INSERT INTO performance_samples(name, duration_ms, context) VALUES (?1, ?2, ?3)",
                params![name, duration_ms, context],
            )
            .map_err(db_error)?;
        Ok(())
    }

    /// Validate the whole snapshot before locking. One transaction preserves
    /// FULL durability without a separate disk commit for every timing stage.
    pub(crate) fn record_performance_batch(&self, samples: &[PerformanceSample<'_>]) -> Result<()> {
        match samples {
            [] => return Ok(()),
            [sample] => {
                return self.record_performance(sample.name, sample.duration_ms, sample.context);
            }
            _ => {}
        }
        for sample in samples {
            sample.validate()?;
        }
        let mut connection = self.writer(super::writer::StoreWriter::Performance)?;
        let transaction = connection.transaction().map_err(db_error)?;
        {
            let mut statement = transaction
                .prepare(
                    "INSERT INTO performance_samples(name, duration_ms, context) VALUES (?1, ?2, ?3)",
                )
                .map_err(db_error)?;
            for sample in samples {
                statement
                    .execute(params![sample.name, sample.duration_ms, sample.context])
                    .map_err(db_error)?;
            }
        }
        transaction.commit().map_err(db_error)
    }
}
