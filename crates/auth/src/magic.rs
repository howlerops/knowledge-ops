//! One-time sign-in links (spec 0208, ADR 0022).
//!
//! A token is 32 random bytes shown once (in the link); the store keeps only its SHA-256, the
//! person it signs in and when it ends. Redeeming removes the row in one step, so a token works
//! once however many requests, threads or server processes try it at the same time. Nothing
//! here logs or prints a token: [`MagicToken`] redacts in `Debug`, errors are fixed text.
//!
//! Time is passed in by the caller (its [`crate::Clock`]), never read here.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ko_kernel::{PersonId, TenantId};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};

use crate::secret::random_token;

/// How long an emailed link lives.
pub const EMAIL_LINK_TTL: Duration = Duration::minutes(15);
/// How long a link an admin made for someone lives.
pub const ADMIN_LINK_TTL: Duration = Duration::minutes(30);
/// Live (unspent, unexpired) tokens one person may have at once.
pub const MAX_LIVE_TOKENS: usize = 5;

/// A sign-in token: 32 random bytes, URL-safe base64 (43 characters). `Debug` prints nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub struct MagicToken(String);

impl std::fmt::Debug for MagicToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MagicToken(..)")
    }
}

impl MagicToken {
    /// A new random token, or `None` when the system has no randomness.
    pub fn generate() -> Option<Self> {
        random_token(32).map(Self)
    }

    /// A value with the shape of a token, or `None` (so garbage never reaches a store).
    pub fn parse(raw: &str) -> Option<Self> {
        let ok = raw.len() == 43
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        ok.then(|| Self(raw.to_owned()))
    }

    /// The value, for the link. Call sites are the only places a token leaves its wrapper.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// SHA-256 of the token: what a store keeps.
    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.0.as_bytes()).into()
    }
}

/// Who a redeemed token signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MagicGrant {
    pub tenant: TenantId,
    pub person: PersonId,
}

#[derive(Debug, thiserror::Error)]
pub enum MagicError {
    #[error("no source of randomness")]
    Random,
    #[error("the sign-in link store failed")]
    Backend,
}

#[async_trait]
pub trait MagicTokens: Send + Sync {
    /// A new token for `person`, good for `ttl` from `now`; `None` when the person already has
    /// `max_live` live tokens (nothing is stored then).
    async fn issue(
        &self,
        tenant: TenantId,
        person: PersonId,
        now: DateTime<Utc>,
        ttl: Duration,
        max_live: usize,
    ) -> Result<Option<MagicToken>, MagicError>;

    /// Spends a token. `Some` for exactly one caller, and only before it ended; a token that is
    /// there is gone afterwards, expired or not.
    async fn redeem(
        &self,
        token: &MagicToken,
        now: DateTime<Utc>,
    ) -> Result<Option<MagicGrant>, MagicError>;

    /// Deletes every token of the person (erasure, deactivation); returns how many.
    async fn revoke_person(&self, person: PersonId) -> Result<usize, MagicError>;
}

// ---------------------------------------------------------------- memory

#[derive(Debug, Clone, Copy)]
struct Entry {
    tenant: TenantId,
    person: PersonId,
    expires_at: DateTime<Utc>,
}

/// In-memory tokens for a server without a database, and for tests. Clones share state.
#[derive(Debug, Clone, Default)]
pub struct MemoryMagicTokens {
    inner: Arc<Mutex<HashMap<[u8; 32], Entry>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl MemoryMagicTokens {
    pub fn new() -> Self {
        Self::default()
    }

    /// Everything the store holds as keys, hex: hashes, never tokens.
    pub fn stored_keys(&self) -> Vec<String> {
        lock(&self.inner)
            .keys()
            .map(|k| k.iter().map(|b| format!("{b:02x}")).collect())
            .collect()
    }

    pub fn len(&self) -> usize {
        lock(&self.inner).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[async_trait]
impl MagicTokens for MemoryMagicTokens {
    async fn issue(
        &self,
        tenant: TenantId,
        person: PersonId,
        now: DateTime<Utc>,
        ttl: Duration,
        max_live: usize,
    ) -> Result<Option<MagicToken>, MagicError> {
        let token = MagicToken::generate().ok_or(MagicError::Random)?;
        let mut map = lock(&self.inner);
        map.retain(|_, e| e.expires_at > now);
        if map.values().filter(|e| e.person == person).count() >= max_live {
            return Ok(None);
        }
        map.insert(
            token.digest(),
            Entry {
                tenant,
                person,
                expires_at: now + ttl,
            },
        );
        Ok(Some(token))
    }

    async fn redeem(
        &self,
        token: &MagicToken,
        now: DateTime<Utc>,
    ) -> Result<Option<MagicGrant>, MagicError> {
        // One lock, one removal: the first caller gets the entry, every other finds nothing.
        let entry = lock(&self.inner).remove(&token.digest());
        Ok(entry.filter(|e| e.expires_at > now).map(|e| MagicGrant {
            tenant: e.tenant,
            person: e.person,
        }))
    }

    async fn revoke_person(&self, person: PersonId) -> Result<usize, MagicError> {
        let mut map = lock(&self.inner);
        let before = map.len();
        map.retain(|_, e| e.person != person);
        Ok(before - map.len())
    }
}

// ---------------------------------------------------------------- Postgres

/// Tokens in Postgres, shared by every server process on the database. Cheap to clone.
///
/// The table is made by [`PgMagicTokens::ensure_schema`] (see ADR 0022 for why it is not a
/// `ko-control-pg` migration). The key is the SHA-256 of the token, so a dump of the table
/// cannot be turned into a link. Redeeming is `DELETE ... RETURNING`, which one process wins.
#[derive(Clone)]
pub struct PgMagicTokens {
    pool: PgPool,
}

impl std::fmt::Debug for PgMagicTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PgMagicTokens")
    }
}

fn backend(e: impl std::fmt::Display) -> MagicError {
    // sqlx errors name no token (only digests are ever bound), but keep the text out of the way.
    tracing::error!(error = %e, "sign-in link store failed");
    MagicError::Backend
}

impl PgMagicTokens {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Creates the table and its index when missing. Safe to call from several processes at once.
    pub async fn ensure_schema(&self) -> Result<(), MagicError> {
        let mut tx = self.pool.begin().await.map_err(backend)?;
        // Two processes starting together must not race on `CREATE TABLE IF NOT EXISTS`.
        sqlx::query("SELECT pg_advisory_xact_lock(7164100208)")
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS magic_tokens (
                 digest     bytea       NOT NULL,
                 tenant_id  uuid        NOT NULL,
                 person_id  uuid        NOT NULL,
                 created_at timestamptz NOT NULL,
                 expires_at timestamptz NOT NULL,
                 CONSTRAINT magic_tokens_pkey PRIMARY KEY (digest),
                 CONSTRAINT magic_tokens_digest_len CHECK (octet_length(digest) = 32)
             )",
        )
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
        sqlx::query("CREATE INDEX IF NOT EXISTS magic_tokens_person ON magic_tokens (person_id)")
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        tx.commit().await.map_err(backend)
    }
}

/// A stable 63-bit key for the advisory lock of one person's issuing.
fn person_lock_key(person: PersonId) -> i64 {
    let d = Sha256::digest(person.as_uuid().as_bytes());
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[..8]);
    i64::from_be_bytes(b) & i64::MAX
}

#[async_trait]
impl MagicTokens for PgMagicTokens {
    async fn issue(
        &self,
        tenant: TenantId,
        person: PersonId,
        now: DateTime<Utc>,
        ttl: Duration,
        max_live: usize,
    ) -> Result<Option<MagicToken>, MagicError> {
        let token = MagicToken::generate().ok_or(MagicError::Random)?;
        let mut tx = self.pool.begin().await.map_err(backend)?;
        // Serialises one person's issuing, so the cap holds under concurrent starts.
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(person_lock_key(person))
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        sqlx::query("DELETE FROM magic_tokens WHERE expires_at <= $1")
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        let live: i64 = sqlx::query("SELECT count(*) AS n FROM magic_tokens WHERE person_id = $1")
            .bind(person.as_uuid())
            .fetch_one(&mut *tx)
            .await
            .map_err(backend)?
            .try_get("n")
            .map_err(backend)?;
        if usize::try_from(live).unwrap_or(usize::MAX) >= max_live {
            tx.rollback().await.map_err(backend)?;
            return Ok(None);
        }
        sqlx::query(
            "INSERT INTO magic_tokens (digest, tenant_id, person_id, created_at, expires_at)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(token.digest().to_vec())
        .bind(tenant.as_uuid())
        .bind(person.as_uuid())
        .bind(now)
        .bind(now + ttl)
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
        tx.commit().await.map_err(backend)?;
        Ok(Some(token))
    }

    async fn redeem(
        &self,
        token: &MagicToken,
        now: DateTime<Utc>,
    ) -> Result<Option<MagicGrant>, MagicError> {
        let row = sqlx::query(
            "DELETE FROM magic_tokens WHERE digest = $1 RETURNING tenant_id, person_id, expires_at",
        )
        .bind(token.digest().to_vec())
        .fetch_optional(&self.pool)
        .await
        .map_err(backend)?;
        let Some(row) = row else { return Ok(None) };
        let expires: DateTime<Utc> = row.try_get("expires_at").map_err(backend)?;
        if expires <= now {
            return Ok(None);
        }
        Ok(Some(MagicGrant {
            tenant: TenantId::from_uuid(row.try_get("tenant_id").map_err(backend)?),
            person: PersonId::from_uuid(row.try_get("person_id").map_err(backend)?),
        }))
    }

    async fn revoke_person(&self, person: PersonId) -> Result<usize, MagicError> {
        let done = sqlx::query("DELETE FROM magic_tokens WHERE person_id = $1")
            .bind(person.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(backend)?;
        Ok(usize::try_from(done.rows_affected()).unwrap_or(usize::MAX))
    }
}
