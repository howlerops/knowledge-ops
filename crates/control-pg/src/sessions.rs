//! `PgSessions`: `ko_auth::SessionStore` in Postgres. Same rules as `MemorySessions`: an idle
//! timeout and an absolute lifetime, expired sessions read as absent and are removed.

use std::sync::Arc;

use async_trait::async_trait;
use ko_auth::{
    Clock, Session, SessionConfig, SessionError, SessionId, SessionStore, SystemClock, random_token,
};
use ko_kernel::{PersonId, TenantId};
use sqlx::{PgPool, Row};

/// Postgres-backed session store. Cheap to clone (it shares the pool).
///
/// Only the SHA-256 of a session id is stored. Time comes from the injected clock (the system
/// clock by default), as in `MemorySessions`; timestamps keep microsecond precision.
#[derive(Clone)]
pub struct PgSessions {
    pool: PgPool,
    clock: Arc<dyn Clock>,
    config: SessionConfig,
}

fn backend(e: impl std::fmt::Display) -> SessionError {
    tracing::error!(error = %e, "session store failed");
    SessionError::Backend
}

impl PgSessions {
    pub fn new(pool: PgPool) -> Self {
        Self::with_clock(pool, Arc::new(SystemClock), SessionConfig::default())
    }

    pub fn with_clock(pool: PgPool, clock: Arc<dyn Clock>, config: SessionConfig) -> Self {
        Self {
            pool,
            clock,
            config,
        }
    }
}

#[async_trait]
impl SessionStore for PgSessions {
    async fn create(&self, tenant: TenantId, person: PersonId) -> Result<SessionId, SessionError> {
        let id = random_token(32)
            .and_then(|t| SessionId::parse(&t))
            .ok_or(SessionError::Random)?;
        let now = self.clock.now();
        // Sweep what has ended, as MemorySessions does on create.
        sqlx::query("DELETE FROM sessions WHERE expires_at <= $1 OR last_seen <= $2")
            .bind(now)
            .bind(now - self.config.idle)
            .execute(&self.pool)
            .await
            .map_err(backend)?;
        sqlx::query(
            "INSERT INTO sessions (digest, tenant_id, person_id, created_at, last_seen, expires_at)
             VALUES ($1, $2, $3, $4, $4, $5)",
        )
        .bind(id.digest().to_vec())
        .bind(tenant.as_uuid())
        .bind(person.as_uuid())
        .bind(now)
        .bind(now + self.config.absolute)
        .execute(&self.pool)
        .await
        .map_err(backend)?;
        Ok(id)
    }

    async fn get(&self, id: &SessionId) -> Result<Option<Session>, SessionError> {
        let now = self.clock.now();
        let idle_cutoff = now - self.config.idle;
        // Live means `now < expires_at` and `now < last_seen + idle`; touch it in the same
        // statement so two requests cannot both pass a stale check.
        let row = sqlx::query(
            "UPDATE sessions SET last_seen = $2
             WHERE digest = $1 AND expires_at > $2 AND last_seen > $3
             RETURNING tenant_id, person_id, created_at, last_seen, expires_at",
        )
        .bind(id.digest().to_vec())
        .bind(now)
        .bind(idle_cutoff)
        .fetch_optional(&self.pool)
        .await
        .map_err(backend)?;
        let Some(row) = row else {
            // Absent, or ended: remove it if it is there.
            sqlx::query(
                "DELETE FROM sessions WHERE digest = $1 AND (expires_at <= $2 OR last_seen <= $3)",
            )
            .bind(id.digest().to_vec())
            .bind(now)
            .bind(idle_cutoff)
            .execute(&self.pool)
            .await
            .map_err(backend)?;
            return Ok(None);
        };
        Ok(Some(Session {
            tenant: TenantId::from_uuid(row.try_get("tenant_id").map_err(backend)?),
            person: PersonId::from_uuid(row.try_get("person_id").map_err(backend)?),
            created_at: row.try_get("created_at").map_err(backend)?,
            last_seen: row.try_get("last_seen").map_err(backend)?,
            expires_at: row.try_get("expires_at").map_err(backend)?,
        }))
    }

    async fn revoke(&self, id: &SessionId) -> Result<bool, SessionError> {
        let done = sqlx::query("DELETE FROM sessions WHERE digest = $1")
            .bind(id.digest().to_vec())
            .execute(&self.pool)
            .await
            .map_err(backend)?;
        Ok(done.rows_affected() > 0)
    }

    async fn revoke_all_for(&self, person: PersonId) -> Result<usize, SessionError> {
        let done = sqlx::query("DELETE FROM sessions WHERE person_id = $1")
            .bind(person.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(backend)?;
        Ok(usize::try_from(done.rows_affected()).unwrap_or(usize::MAX))
    }
}
