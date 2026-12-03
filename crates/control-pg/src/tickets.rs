//! `PgTickets`: one-time download tickets in Postgres (spec 0070), so a ticket issued by one
//! server process redeems on another, exactly once.
//!
//! A ticket is 256 random bits shown to its holder once; only its SHA-256 is stored. Redeeming
//! deletes the row in one statement (`DELETE ... RETURNING`), so of any number of concurrent
//! attempts, across processes, exactly one gets the row. Whatever the outcome, a ticket that
//! exists is gone afterwards: a try for another file, or after it expired, spends it too.
//! Time comes from an injected [`Clock`], as in `PgSessions`.
//!
//! The file is named by a bare `Uuid` because the file types live in a higher layer; the
//! adapter in `ko-api` converts.

use std::sync::Arc;
use std::time::Duration;

use ko_auth::{Clock, SystemClock, random_token};
use ko_kernel::{PersonId, TenantId};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::PgError;

/// How long a ticket can be redeemed.
pub const TICKET_TTL: Duration = Duration::from_secs(60);
/// Unredeemed tickets kept at once; past this, issuing is refused until some expire.
pub const MAX_TICKETS: i64 = 4096;

/// Postgres-backed ticket store. Cheap to clone (it shares the pool).
#[derive(Clone)]
pub struct PgTickets {
    pool: PgPool,
    clock: Arc<dyn Clock>,
    ttl: Duration,
}

impl std::fmt::Debug for PgTickets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PgTickets")
    }
}

fn digest(ticket: &str) -> Vec<u8> {
    Sha256::digest(ticket.as_bytes()).to_vec()
}

impl PgTickets {
    /// Tickets good for [`TICKET_TTL`] on the system clock.
    pub fn new(pool: PgPool) -> Self {
        Self::with_clock(pool, Arc::new(SystemClock))
    }

    /// [`PgTickets::new`] with the time injected.
    pub fn with_clock(pool: PgPool, clock: Arc<dyn Clock>) -> Self {
        Self {
            pool,
            clock,
            ttl: TICKET_TTL,
        }
    }

    /// A new ticket for `person` of `tenant` to download `item`. `None` when too many are open
    /// or the system has no randomness.
    pub async fn issue(
        &self,
        tenant: TenantId,
        person: PersonId,
        item: Uuid,
    ) -> Result<Option<String>, PgError> {
        let Some(ticket) = random_token(32) else {
            return Ok(None);
        };
        let now = self.clock.now();
        let ttl = chrono::Duration::from_std(self.ttl)
            .map_err(|_| PgError::Corrupt("ticket lifetime out of range".to_owned()))?;
        // Sweep what has ended, so the table stays small.
        sqlx::query("DELETE FROM download_tickets WHERE expires_at <= $1")
            .bind(now)
            .execute(&self.pool)
            .await?;
        // One statement counts and inserts, so the bound holds without a lock.
        let done = sqlx::query(
            "INSERT INTO download_tickets (digest, tenant_id, person_id, item_id, created_at, expires_at)
             SELECT $1, $2, $3, $4, $5, $6
             WHERE (SELECT count(*) FROM download_tickets WHERE expires_at > $5) < $7",
        )
        .bind(digest(&ticket))
        .bind(tenant.as_uuid())
        .bind(person.as_uuid())
        .bind(item)
        .bind(now)
        .bind(now + ttl)
        .bind(MAX_TICKETS)
        .execute(&self.pool)
        .await?;
        Ok((done.rows_affected() == 1).then_some(ticket))
    }

    /// Spends a ticket: `Some` only for the file it was issued for and before it expired.
    pub async fn take(
        &self,
        ticket: &str,
        item: Uuid,
    ) -> Result<Option<(TenantId, PersonId)>, PgError> {
        let now = self.clock.now();
        let row = sqlx::query(
            "DELETE FROM download_tickets WHERE digest = $1
             RETURNING tenant_id, person_id, item_id, expires_at",
        )
        .bind(digest(ticket))
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else { return Ok(None) };
        let held: Uuid = row.try_get("item_id")?;
        let expires: chrono::DateTime<chrono::Utc> = row.try_get("expires_at")?;
        if held != item || expires <= now {
            return Ok(None);
        }
        Ok(Some((
            TenantId::from_uuid(row.try_get("tenant_id")?),
            PersonId::from_uuid(row.try_get("person_id")?),
        )))
    }
}
