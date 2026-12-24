use sqlx::{PgPool, migrate::Migration};
use std::collections::BTreeSet;

// These substitutions are already in the installed SQLx history. Freeze the
// exact scripts and check each affected overload across its upgrade below.
// New changes must declare the whole function, not extend this list.
#[rustfmt::skip]
const SUBSTITUTIONS: &[(i64, usize, &str)] = &[
    (151, 3, "010dff911a650e5a57d42996191f7964fcb7c768a25e5b40666998dddf3ad49c9b2397a2349327743068f15698a6c204"),
    (172, 1, "a0f5767fffb1002f58a422be4dea88823442f1eaf1964ffc537348678a8df6dc5cff612e2a12d4c4f7ce0aabe9776027"),
    (175, 1, "e1934b81035bb5b0ea044d40efdcd64a2e6b19efb11635606a0871a8d09c65ec73bffec75ee7e46dedb3949b42257c59"),
    (177, 1, "8612663e55813fe93164c507926c26dc4775f12aad804f8ca25dca4fdf210f766e97398e5cc6ca7212de9e789d8e42a1"),
    (179, 1, "17801cb127beedddc008a19e8ba0da198750ecde6226d6fe928827cc1faceb6982bf23689fa6af74caa3a352c48084c4"),
    (180, 4, "a101845724d7bf34d4936edad9fe4eff3deded90746a79bc541b836819d9f253241245fe1b46ee9a664f4f3c9606fdf3"),
    (186, 3, "453e611f676e4f4ef1eed6f31d57e231db775a7c184fecdf0dfac1bd08bae5483bf6697045ed2ea01f2d8e6a66dbdb92"),
    (187, 5, "2fe76c33076d68d2a0669a23e2c21e2a50ea05db3219a25585f52b5ebd4a407593416a6e46a9def05242c47bf0911f8a"),
    (188, 1, "9c983f33c7d7e02c4f033dc58de2cc2efbf1bd3dc604aeebba9f05bc2fbf7524fc32b6252d67e484f258ecd938323280"),
];

fn substitutions<'a>(scripts: impl Iterator<Item = &'a Migration>) -> Vec<(i64, String)> {
    scripts
        .filter(|m| {
            m.version > 126
                && m.sql
                    .as_str()
                    .to_ascii_lowercase()
                    .contains("pg_get_functiondef")
        })
        .map(|m| (m.version, hex::encode(&m.checksum)))
        .collect()
}

#[test]
fn a_copied_or_modified_substitution_cannot_match_history() {
    let migrations = sqlx::migrate!("./migrations");
    let old = migrations.iter().find(|m| m.version == 151).unwrap();
    let mut copied = old.clone();
    copied.version = migrations.iter().last().unwrap().version + 1;
    let changed = Migration::new(
        old.version,
        old.description.clone(),
        old.migration_type,
        sqlx::SqlStr::from_static("SELECT pg_catalog.PG_GET_FUNCTIONDEF(1)"),
        false,
    );
    let found = substitutions([&copied, &changed].into_iter());
    assert_eq!(found.len(), 2);
    for (version, digest) in found {
        assert!(
            !SUBSTITUTIONS
                .iter()
                .any(|&(v, _, hash)| v == version && hash == digest)
        );
    }
}

#[test]
fn new_migrations_replace_functions_by_definition_not_by_source_edit() {
    let expected: Vec<_> = SUBSTITUTIONS
        .iter()
        .map(|&(v, _, checksum)| (v, checksum.to_owned()))
        .collect();
    assert_eq!(
        substitutions(sqlx::migrate!("./migrations").iter()),
        expected,
        "immutable migration changed or new source edit: declare the complete function"
    );
}

pub(super) fn checkpoints(previous: i64) -> BTreeSet<i64> {
    let mut versions = BTreeSet::from([92, 121, 126, 132, 143, 150, previous]);
    for &(version, _, _) in SUBSTITUTIONS {
        versions.extend([version - 1, version]);
    }
    versions
}

pub(super) async fn targets(pool: &PgPool, migration: &Migration) -> Vec<(String, String)> {
    let Some(&(_, count, checksum)) = SUBSTITUTIONS.iter().find(|m| m.0 == migration.version)
    else {
        return Vec::new();
    };
    assert_eq!(hex::encode(&migration.checksum), checksum);
    // The pinned scripts use literal regprocedure casts. Resolve the exact
    // signatures, never an arbitrary overload or a name inferred from a diff.
    let rows = sqlx::query_as(
        "SELECT DISTINCT sig[1], pg_get_functiondef(sig[1]::regprocedure)
         FROM regexp_matches($1,'''(relay_hosted[.][^'']+)''::regprocedure','g') AS sig
         ORDER BY 1",
    )
    .bind(migration.sql.as_str())
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), count, "migration {}", migration.version);
    rows
}
