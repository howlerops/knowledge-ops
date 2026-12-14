//! The migration runner. Plain numbered SQL files, applied once, in order, under an advisory
//! lock so two servers starting together do not race.

use sqlx::{PgPool, Row};

use crate::PgError;

/// One migration: its number, a name, and its SQL (embedded at build time).
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: i32,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Every migration this build knows, in order. Append only; never edit one that has shipped.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "registry",
        sql: include_str!("../migrations/0001_registry.sql"),
    },
    Migration {
        version: 2,
        name: "usage",
        sql: include_str!("../migrations/0002_usage.sql"),
    },
    Migration {
        version: 3,
        name: "jobs",
        sql: include_str!("../migrations/0003_jobs.sql"),
    },
    Migration {
        version: 4,
        name: "sessions",
        sql: include_str!("../migrations/0004_sessions.sql"),
    },
    Migration {
        version: 5,
        name: "download_tickets",
        sql: include_str!("../migrations/0005_download_tickets.sql"),
    },
    Migration {
        version: 6,
        name: "job_not_before",
        sql: include_str!("../migrations/0006_job_not_before.sql"),
    },
    Migration {
        version: 7,
        name: "signin_limits",
        sql: include_str!("../migrations/0007_signin_limits.sql"),
    },
    Migration {
        version: 8,
        name: "dev_requests",
        sql: include_str!("../migrations/0008_dev_requests.sql"),
    },
    Migration {
        version: 9,
        name: "dev_shape",
        sql: include_str!("../migrations/0009_dev_shape.sql"),
    },
    Migration {
        version: 10,
        name: "dev_preview",
        sql: include_str!("../migrations/0010_dev_preview.sql"),
    },
    Migration {
        version: 11,
        name: "dev_access",
        sql: include_str!("../migrations/0011_dev_access.sql"),
    },
];

/// Key of the advisory lock that serialises migration runs ("ko-ctl-pg").
const LOCK_KEY: i64 = 0x6b6f_2d63_746c_7067;

/// Applies the migrations not yet recorded in `schema_migrations`; returns the versions applied
/// by this call. Idempotent, and safe to call from several processes at once: the whole run is
/// one transaction holding a transaction-level advisory lock, so a second runner waits, then
/// finds everything applied.
pub async fn migrate(pool: &PgPool) -> Result<Vec<i32>, PgError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
             version    integer     NOT NULL PRIMARY KEY,
             name       text        NOT NULL,
             applied_at timestamptz NOT NULL DEFAULT now()
         )",
    )
    .execute(&mut *tx)
    .await?;
    let rows = sqlx::query("SELECT version, name FROM schema_migrations")
        .fetch_all(&mut *tx)
        .await?;
    let mut applied_names = std::collections::BTreeMap::new();
    for row in rows {
        applied_names.insert(
            row.try_get::<i32, _>("version")?,
            row.try_get::<String, _>("name")?,
        );
    }
    let mut applied = Vec::new();
    for m in MIGRATIONS {
        if let Some(name) = applied_names.get(&m.version) {
            if name != m.name {
                return Err(PgError::MigrationMismatch {
                    version: m.version,
                    applied: name.clone(),
                    expected: m.name,
                });
            }
            continue;
        }
        sqlx::raw_sql(m.sql)
            .execute(&mut *tx)
            .await
            .map_err(|source| PgError::Migration {
                version: m.version,
                name: m.name,
                source,
            })?;
        sqlx::query("INSERT INTO schema_migrations (version, name) VALUES ($1, $2)")
            .bind(m.version)
            .bind(m.name)
            .execute(&mut *tx)
            .await?;
        applied.push(m.version);
    }
    tx.commit().await?;
    Ok(applied)
}

/// Opens a pool on `database_url` (a `postgres://` URL). Does not migrate: call [`migrate`].
pub async fn connect(database_url: &str) -> Result<PgPool, PgError> {
    Ok(sqlx::postgres::PgPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await?)
}
