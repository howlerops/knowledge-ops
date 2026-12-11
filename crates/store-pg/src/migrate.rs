//! The lock discipline of `migrate` (spec 0175).
//!
//! A commit takes its table locks in an order that is not fixed: the first run of the statement on a
//! connection takes `node_versions` and then `node_text` (parse order), a later run of the cached plan
//! `node_text` and then `node_versions` (plan-cache order), and a commit then goes on to `edge_versions`.
//! A DDL transaction that *waits* for one of those locks while holding another can therefore be in a
//! cycle with a commit whichever order it uses. So `migrate` never waits for a relation lock that a
//! commit may hold:
//!
//! 1. When the schema is complete it runs no DDL at all (`schema_is_current`, catalog reads only), so a
//!    server that starts on a migrated database takes no table lock.
//! 2. When something is missing it takes the tables it will alter with `LOCK TABLE .. NOWAIT` (a lock
//!    that is not free is an error, not a wait), all of them before the first DDL statement, and starts
//!    over after a pause when one is busy. A transaction that never waits is in no cycle.
//! 3. The index steps (`CREATE INDEX CONCURRENTLY`, `ATTACH PARTITION`) lock only the new index
//!    exclusively and the tables with `ShareUpdateExclusive` / `AccessShare`, which a commit's
//!    `RowExclusive` does not conflict with (checked in `tests/migrate_locks.rs`).

use std::time::Duration;

use sqlx::PgConnection;

use crate::error::{PgStoreError, is_lock_unavailable};

/// Tables `migrate` alters or indexes, and the mode it needs on each (`schema.sql`: the column and the
/// parent indexes of `node_text`; indexes of `node_versions` and `edge_versions`). Taking a lock on a
/// partitioned table takes it on every partition too.
pub(crate) const DDL_LOCKS: [(&str, &str); 3] = [
    ("node_text", "ACCESS EXCLUSIVE"),
    ("node_versions", "SHARE"),
    ("edge_versions", "SHARE"),
];

/// Every table, index and sequence `schema.sql` makes with `IF NOT EXISTS`. A unit test compares this
/// list with the file, so a new object cannot be left out of `schema_is_current`.
pub(crate) const SCHEMA_OBJECTS: &[&str] = &[
    "ko_seq",
    "graphs",
    "lines",
    "commits",
    "branches",
    "node_versions",
    "node_versions_ty",
    "node_text",
    "node_text_tokens",
    "node_text_props",
    "node_text_typed",
    "edge_versions",
    "edge_versions_from",
    "edge_versions_to",
    "scrub_runs",
];

/// How many times a busy lock is retried (about a minute and a half in all) before `migrate` gives up
/// with an error; the next `migrate` starts over.
pub(crate) const LOCK_ATTEMPTS: u32 = 400;

/// The pause before attempt `n + 1`: 10 ms growing to 250 ms.
pub(crate) fn pause(n: u32) -> Duration {
    Duration::from_millis((10 * (u64::from(n) + 1)).min(250))
}

/// Whether the database has everything `schema.sql` makes and nothing the migration replaces. Reads
/// the catalogs only (`to_regclass` takes no lock; `pg_get_indexdef` and the like would, which is why
/// the 0157 index is recognised by its dependency on `node_text_key`), so it is safe at any time.
pub(crate) async fn schema_is_current(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COALESCE((SELECT bool_and(to_regclass(o) IS NOT NULL) FROM unnest($1::text[]) AS o), false) \
           AND to_regproc('node_text_key') IS NOT NULL \
           AND EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass('node_text') \
                         AND attname = 'ty' AND NOT attisdropped) \
           AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_class'::regclass \
                             AND d.refclassid = 'pg_proc'::regclass \
                             AND d.refobjid = to_regproc('node_text_key') \
                             AND d.objid = to_regclass('node_text_typed'))",
    )
    .bind(SCHEMA_OBJECTS)
    .fetch_one(&mut *conn)
    .await
}

/// Takes the locks `DDL_LOCKS` names (those tables that exist) with `NOWAIT`. `Ok(false)` when one is
/// busy: the caller rolls back (which frees what was taken) and tries again later.
pub(crate) async fn lock_for_ddl(tx: &mut PgConnection) -> Result<bool, PgStoreError> {
    for (table, mode) in DDL_LOCKS {
        let there: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&mut *tx)
            .await?;
        if !there {
            continue;
        }
        let taken = sqlx::query(sqlx::AssertSqlSafe(format!(
            "LOCK TABLE {table} IN {mode} MODE NOWAIT"
        )))
        .execute(&mut *tx)
        .await;
        match taken {
            Ok(_) => {}
            Err(e) if is_lock_unavailable(&e) => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names after `CREATE <kind> IF NOT EXISTS` in schema.sql.
    fn created_names(schema: &str) -> Vec<String> {
        let mut out = Vec::new();
        for line in schema.lines() {
            let l = line.trim_start();
            for kind in [
                "CREATE TABLE IF NOT EXISTS ",
                "CREATE INDEX IF NOT EXISTS ",
                "CREATE SEQUENCE IF NOT EXISTS ",
            ] {
                if let Some(rest) = l.strip_prefix(kind) {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    out.push(name);
                }
            }
        }
        out
    }

    #[test]
    fn every_object_schema_sql_makes_is_checked_by_schema_is_current() {
        let mut made = created_names(crate::SCHEMA);
        made.sort();
        let mut listed: Vec<String> = SCHEMA_OBJECTS.iter().map(|s| (*s).to_owned()).collect();
        listed.sort();
        assert_eq!(made, listed, "schema.sql and SCHEMA_OBJECTS differ");
    }

    #[test]
    fn schema_sql_has_no_other_ddl_than_the_two_the_current_check_knows() {
        // Every statement that is not CREATE .. IF NOT EXISTS must be covered by `schema_is_current`
        // (the column and the function) or it would run on every start, taking locks.
        let others: Vec<&str> = crate::SCHEMA
            .lines()
            .map(str::trim_start)
            .filter(|l| {
                [
                    "ALTER ",
                    "DROP ",
                    "CREATE OR REPLACE ",
                    "CREATE UNIQUE",
                    "CREATE EXTENSION",
                    "TRUNCATE",
                    "UPDATE ",
                    "DELETE ",
                ]
                .iter()
                .any(|p| l.starts_with(p))
            })
            .collect();
        assert_eq!(
            others,
            vec![
                "ALTER TABLE node_text ADD COLUMN IF NOT EXISTS ty text;",
                "CREATE OR REPLACE FUNCTION node_text_key(ty text, props jsonb) RETURNS jsonb",
            ],
            "a new kind of statement in schema.sql: make `schema_is_current` see it"
        );
    }

    #[test]
    fn the_pause_grows_and_stops_at_a_quarter_second() {
        assert_eq!(pause(0), Duration::from_millis(10));
        assert!(pause(5) > pause(1));
        assert_eq!(pause(399), Duration::from_millis(250));
    }
}
