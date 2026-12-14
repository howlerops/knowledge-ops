//! Spec 0217 in Postgres (migration 7): the daily sign-in counts and personal MCP tokens.
//!
//! - [`PgSignInCounts`]: `ko_auth::SignInCounts`. One upsert per count, so every server process
//!   on the database adds to the same number, and a restart or an idle stop forgets nothing.
//! - [`PgPersonalTokens`]: `ko_auth::PersonalTokens`. Only the SHA-256 of a token is stored.

use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use ko_auth::{
    CountError, PersonalToken, PersonalTokenError, PersonalTokenGrant, PersonalTokenInfo,
    PersonalTokens, SignInCounts,
};
use ko_kernel::{PersonId, TenantId};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Days of counts kept behind the newest (older rows are deleted as new days begin).
const KEEP_DAYS: i64 = 2;

/// Daily sign-in counts in Postgres. Cheap to clone.
#[derive(Clone)]
pub struct PgSignInCounts {
    pool: PgPool,
}

impl PgSignInCounts {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl SignInCounts for PgSignInCounts {
    async fn bump(&self, kind: &str, key: &str, day: NaiveDate) -> Result<u32, CountError> {
        let fail = |e: sqlx::Error| {
            tracing::error!(error = %e, "sign-in count store failed");
            CountError::Backend
        };
        let row = sqlx::query(
            "INSERT INTO signin_counts (kind, key, day, count) VALUES ($1, $2, $3, 1)
             ON CONFLICT (kind, key, day) DO UPDATE SET count = signin_counts.count + 1
             RETURNING count",
        )
        .bind(kind)
        .bind(key)
        .bind(day)
        .fetch_one(&self.pool)
        .await
        .map_err(fail)?;
        let count: i32 = row.try_get("count").map_err(fail)?;
        if count == 1 {
            // The first count of a key on a day: a cheap moment to forget old days.
            sqlx::query("DELETE FROM signin_counts WHERE day < $1")
                .bind(day - Duration::days(KEEP_DAYS))
                .execute(&self.pool)
                .await
                .map_err(fail)?;
        }
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }
}

/// Personal tokens in Postgres. Cheap to clone.
#[derive(Clone)]
pub struct PgPersonalTokens {
    pool: PgPool,
}

impl PgPersonalTokens {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn backend(e: impl std::fmt::Display) -> PersonalTokenError {
    tracing::error!(error = %e, "personal token store failed");
    PersonalTokenError::Backend
}

fn info(row: &sqlx::postgres::PgRow) -> Result<PersonalTokenInfo, PersonalTokenError> {
    Ok(PersonalTokenInfo {
        id: row.try_get("id").map_err(backend)?,
        name: row.try_get("name").map_err(backend)?,
        created_at: row.try_get("created_at").map_err(backend)?,
        expires_at: row.try_get("expires_at").map_err(backend)?,
        last_used_at: row.try_get("last_used_at").map_err(backend)?,
    })
}

#[async_trait]
impl PersonalTokens for PgPersonalTokens {
    async fn create(
        &self,
        tenant: TenantId,
        person: PersonId,
        name: &str,
        now: DateTime<Utc>,
        ttl: Duration,
        max_live: usize,
    ) -> Result<Option<(PersonalTokenInfo, PersonalToken)>, PersonalTokenError> {
        let token = PersonalToken::generate().ok_or(PersonalTokenError::Random)?;
        let mut tx = self.pool.begin().await.map_err(backend)?;
        // One maker per person at a time, so two creates cannot both pass the cap.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 217))")
            .bind(person.as_uuid().to_string())
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        sqlx::query("DELETE FROM personal_tokens WHERE person_id = $1 AND expires_at <= $2")
            .bind(person.as_uuid())
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        let live: i64 =
            sqlx::query("SELECT count(*) AS n FROM personal_tokens WHERE person_id = $1")
                .bind(person.as_uuid())
                .fetch_one(&mut *tx)
                .await
                .map_err(backend)?
                .try_get("n")
                .map_err(backend)?;
        if usize::try_from(live).unwrap_or(usize::MAX) >= max_live {
            return Ok(None);
        }
        let made = PersonalTokenInfo {
            id: Uuid::new_v4(),
            name: name.to_owned(),
            created_at: now,
            expires_at: now + ttl,
            last_used_at: None,
        };
        sqlx::query(
            "INSERT INTO personal_tokens (id, digest, tenant_id, person_id, name, created_at, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(made.id)
        .bind(token.digest().to_vec())
        .bind(tenant.as_uuid())
        .bind(person.as_uuid())
        .bind(&made.name)
        .bind(made.created_at)
        .bind(made.expires_at)
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
        tx.commit().await.map_err(backend)?;
        Ok(Some((made, token)))
    }

    async fn list(
        &self,
        tenant: TenantId,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<Vec<PersonalTokenInfo>, PersonalTokenError> {
        let rows = sqlx::query(
            "SELECT id, name, created_at, expires_at, last_used_at FROM personal_tokens
             WHERE tenant_id = $1 AND person_id = $2 AND expires_at > $3
             ORDER BY created_at DESC, id DESC",
        )
        .bind(tenant.as_uuid())
        .bind(person.as_uuid())
        .bind(now)
        .fetch_all(&self.pool)
        .await
        .map_err(backend)?;
        rows.iter().map(info).collect()
    }

    async fn revoke(
        &self,
        tenant: TenantId,
        person: PersonId,
        id: Uuid,
    ) -> Result<bool, PersonalTokenError> {
        let done = sqlx::query(
            "DELETE FROM personal_tokens WHERE id = $1 AND tenant_id = $2 AND person_id = $3",
        )
        .bind(id)
        .bind(tenant.as_uuid())
        .bind(person.as_uuid())
        .execute(&self.pool)
        .await
        .map_err(backend)?;
        Ok(done.rows_affected() > 0)
    }

    async fn revoke_person(&self, person: PersonId) -> Result<usize, PersonalTokenError> {
        let done = sqlx::query("DELETE FROM personal_tokens WHERE person_id = $1")
            .bind(person.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(backend)?;
        Ok(usize::try_from(done.rows_affected()).unwrap_or(usize::MAX))
    }

    async fn find(
        &self,
        token: &PersonalToken,
        now: DateTime<Utc>,
    ) -> Result<Option<PersonalTokenGrant>, PersonalTokenError> {
        let row = sqlx::query(
            "UPDATE personal_tokens SET last_used_at = $2
             WHERE digest = $1 AND expires_at > $2
             RETURNING id, tenant_id, person_id",
        )
        .bind(token.digest().to_vec())
        .bind(now)
        .fetch_optional(&self.pool)
        .await
        .map_err(backend)?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(PersonalTokenGrant {
            id: row.try_get("id").map_err(backend)?,
            tenant: TenantId::from_uuid(row.try_get("tenant_id").map_err(backend)?),
            person: PersonId::from_uuid(row.try_get("person_id").map_err(backend)?),
        }))
    }
}
