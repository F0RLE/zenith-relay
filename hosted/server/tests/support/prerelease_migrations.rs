use sqlx::migrate::Migrator;

pub fn migrations() -> Migrator {
    let mut migrations = sqlx::migrate!("./tests/fixtures/prerelease-migrations");
    migrations.create_schema("relay_hosted");
    migrations.dangerous_set_table_name("relay_hosted._sqlx_migrations");
    migrations
}
