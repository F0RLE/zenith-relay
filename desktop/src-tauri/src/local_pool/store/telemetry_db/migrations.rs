use super::{Connection, ErrorCode, LocalPoolError, Result, db_error};

mod attempts;
mod cache_windows;
mod context_bands;
mod conversation;
mod diagnostics;
mod early;
mod image_pricing;
mod image_timing;
mod image_usage;
mod late;
mod performance_retention;
mod send_usage;
mod service_tiers;
mod state_items;
mod unknown_tiers;
mod usage_filter_reads;
mod usage_page_order;
mod usage_reads;
mod weekly_capacity;

#[cfg(test)]
pub(super) use diagnostics::migrate_046;
#[cfg(test)]
pub(super) use usage_filter_reads::MIGRATION_039;
#[cfg(test)]
pub(super) use usage_reads::MIGRATION_043;

use {early::*, late::*};

enum Migration {
    Sql(&'static str),
    Custom(fn(&mut Connection) -> Result<()>),
}

impl Migration {
    fn apply(&self, connection: &mut Connection) -> Result<()> {
        match self {
            Self::Sql(sql) => connection.execute_batch(sql).map_err(db_error),
            Self::Custom(run) => run(connection),
        }
    }
}

use Migration::{Custom, Sql};

// Slot 0 upgrades schema 0 to 1. Append new steps without changing earlier slots.
const MIGRATIONS: &[Migration] = &[
    Sql(MIGRATION_001),
    Sql(MIGRATION_002),
    Sql(MIGRATION_003),
    Sql(MIGRATION_004),
    Sql(MIGRATION_005),
    Sql(MIGRATION_006),
    Sql(MIGRATION_007),
    Sql(MIGRATION_008),
    Sql(MIGRATION_009),
    Sql(MIGRATION_010),
    Sql(MIGRATION_011),
    Sql(MIGRATION_012),
    Sql(MIGRATION_013),
    Sql(MIGRATION_014),
    Sql(MIGRATION_015),
    Sql(MIGRATION_016),
    Sql(MIGRATION_017),
    Sql(MIGRATION_018),
    Sql(MIGRATION_019),
    Sql(MIGRATION_020),
    Sql(MIGRATION_021),
    Sql(MIGRATION_022),
    Sql(MIGRATION_023),
    Sql(MIGRATION_024),
    Sql(MIGRATION_025),
    Sql(MIGRATION_026),
    Sql(MIGRATION_027),
    Sql(MIGRATION_028),
    Sql(MIGRATION_029),
    Sql(MIGRATION_030),
    Sql(MIGRATION_031),
    Custom(context_bands::migrate_032),
    Sql(attempts::MIGRATION_033),
    Custom(service_tiers::migrate_034),
    Custom(unknown_tiers::migrate_035),
    Custom(send_usage::migrate_036),
    Sql(usage_reads::MIGRATION_037),
    Sql(image_usage::MIGRATION_038),
    Sql(usage_filter_reads::MIGRATION_039),
    Sql(state_items::MIGRATION_040),
    Sql(weekly_capacity::MIGRATION_041),
    Sql(usage_page_order::MIGRATION_042),
    Sql(usage_reads::MIGRATION_043),
    Sql(usage_reads::MIGRATION_044),
    Sql(performance_retention::MIGRATION_045),
    Custom(diagnostics::migrate_046),
    Custom(image_pricing::migrate_047),
    Custom(image_timing::migrate_048),
    Custom(cache_windows::migrate_049),
    Custom(context_bands::migrate_050),
    Sql(conversation::MIGRATION_051),
];

pub(super) const LOCAL_DATABASE_SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

fn schema_version(connection: &Connection) -> Result<u32> {
    connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(db_error)
}

pub(super) fn migrate_schema(connection: &mut Connection) -> Result<()> {
    let version = schema_version(connection)?;
    if version > LOCAL_DATABASE_SCHEMA_VERSION {
        return Err(LocalPoolError::new(
            ErrorCode::UnsupportedSchema,
            format!(
                "local database schema {version} is newer than supported schema {LOCAL_DATABASE_SCHEMA_VERSION}"
            ),
        ));
    }
    for migration in &MIGRATIONS[version as usize..] {
        migration.apply(connection)?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn prepare_schema_fixture(connection: &mut Connection, version: usize) {
    assert_eq!(schema_version(connection).unwrap(), 0);
    for migration in &MIGRATIONS[..version] {
        migration.apply(connection).unwrap();
    }
    assert_eq!(schema_version(connection).unwrap() as usize, version);
}

#[test]
fn migrations_record_each_version_in_order() {
    let mut connection = Connection::open_in_memory().unwrap();
    for (index, migration) in MIGRATIONS.iter().enumerate() {
        migration.apply(&mut connection).unwrap();
        assert_eq!(schema_version(&connection).unwrap() as usize, index + 1);
    }
}

pub(super) const MAX_RESPONSE_AFFINITY_ROWS: usize = 16_384;
pub(super) const MAX_STATE_JSON_BYTES: usize = 16 * 1024 * 1024;
