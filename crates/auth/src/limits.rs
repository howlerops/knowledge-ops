//! Daily sign-in counts and per-person tokens for MCP clients (spec 0217).
//!
//! - [`SignInCounts`]: how many times a key (always a hash: of an address, of a client address)
//!   was used on a day. The server caps link mail with it; the Postgres store
//!   (`ko_control_pg::PgSignInCounts`) keeps the counts across a restart and between processes.
//! - [`PersonalTokens`]: a person's own bearer tokens for `/mcp` and the shared entries (0235). A token is shown once; a store
//!   keeps only its SHA-256, a name, and when it was made, ends and was last used.
//!
//! Time is passed in by the caller (its [`crate::Clock`]), never read here. Nothing here logs a
//! token or an address.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use ko_kernel::{PersonId, TenantId};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::secret::random_token;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The hex SHA-256 of `text` under a fixed prefix: the key a count is kept under, so a store of
/// counts holds no address.
pub fn count_key(text: &str) -> String {
    Sha256::digest(format!("ko-signin-count:{text}").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ---------------------------------------------------------------- counts

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CountError {
    #[error("the sign-in count store failed")]
    Backend,
}

#[async_trait]
pub trait SignInCounts: Send + Sync {
    /// Counts one use of `key` (a hash, see [`count_key`]) of `kind` on `day`, and returns the
    /// count after it (1 for the first).
    async fn bump(&self, kind: &str, key: &str, day: NaiveDate) -> Result<u32, CountError>;
}

/// One count: its kind, its hashed key and its day.
type CountSlot = (String, String, NaiveDate);

/// Counts in memory, for a server without a database and for tests. Days before the newest one
/// counted are forgotten. Clones share state.
#[derive(Debug, Clone, Default)]
pub struct MemorySignInCounts {
    inner: Arc<Mutex<HashMap<CountSlot, u32>>>,
}

impl MemorySignInCounts {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every key held, for tests of what a dump would show.
    pub fn stored_keys(&self) -> Vec<String> {
        lock(&self.inner).keys().map(|k| k.1.clone()).collect()
    }
}

#[async_trait]
impl SignInCounts for MemorySignInCounts {
    async fn bump(&self, kind: &str, key: &str, day: NaiveDate) -> Result<u32, CountError> {
        let mut map = lock(&self.inner);
        map.retain(|k, _| k.2 >= day);
        let n = map
            .entry((kind.to_owned(), key.to_owned(), day))
            .or_insert(0);
        *n = n.saturating_add(1);
        Ok(*n)
    }
}

/// A store that always fails, for tests of what the server does then.
#[derive(Debug, Clone, Copy, Default)]
pub struct FailingSignInCounts;

#[async_trait]
impl SignInCounts for FailingSignInCounts {
    async fn bump(&self, _: &str, _: &str, _: NaiveDate) -> Result<u32, CountError> {
        Err(CountError::Backend)
    }
}

// ---------------------------------------------------------------- personal tokens

/// What every personal token starts with, so it is recognised (and refused) without a lookup
/// on any route it does not open.
pub const PERSONAL_TOKEN_PREFIX: &str = "ko_mcp_";
/// The most live tokens one person may hold.
pub const MAX_PERSONAL_TOKENS: usize = 10;
/// How long a token lives when its maker does not say.
pub const PERSONAL_TOKEN_TTL: Duration = Duration::days(90);
/// The longest a token may live.
pub const PERSONAL_TOKEN_MAX_TTL: Duration = Duration::days(365);

/// A personal token: [`PERSONAL_TOKEN_PREFIX`] and 32 random bytes in URL-safe base64. `Debug`
/// prints nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub struct PersonalToken(String);

impl std::fmt::Debug for PersonalToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PersonalToken(..)")
    }
}

impl PersonalToken {
    /// A new random token, or `None` when the system has no randomness.
    pub fn generate() -> Option<Self> {
        random_token(32).map(|t| Self(format!("{PERSONAL_TOKEN_PREFIX}{t}")))
    }

    /// A value with the shape of a token, or `None`.
    pub fn parse(raw: &str) -> Option<Self> {
        let rest = raw.strip_prefix(PERSONAL_TOKEN_PREFIX)?;
        let ok = rest.len() == 43
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        ok.then(|| Self(raw.to_owned()))
    }

    /// The value, shown to its maker once.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// SHA-256 of the token: what a store keeps.
    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.0.as_bytes()).into()
    }
}

/// What a person sees of one of their tokens (never the token).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonalTokenInfo {
    pub id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

/// Who a token stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonalTokenGrant {
    pub id: Uuid,
    pub tenant: TenantId,
    pub person: PersonId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PersonalTokenError {
    #[error("no source of randomness")]
    Random,
    #[error("the token store failed")]
    Backend,
}

#[async_trait]
pub trait PersonalTokens: Send + Sync {
    /// A new token for `person`, good for `ttl` from `now`. `None` when the person already holds
    /// `max_live` live tokens (nothing is stored then).
    async fn create(
        &self,
        tenant: TenantId,
        person: PersonId,
        name: &str,
        now: DateTime<Utc>,
        ttl: Duration,
        max_live: usize,
    ) -> Result<Option<(PersonalTokenInfo, PersonalToken)>, PersonalTokenError>;

    /// The person's live tokens, newest first.
    async fn list(
        &self,
        tenant: TenantId,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<Vec<PersonalTokenInfo>, PersonalTokenError>;

    /// Deletes one of the person's own tokens; false when they have no token with that id.
    async fn revoke(
        &self,
        tenant: TenantId,
        person: PersonId,
        id: Uuid,
    ) -> Result<bool, PersonalTokenError>;

    /// Deletes every token of the person (erasure, deactivation); returns how many.
    async fn revoke_person(&self, person: PersonId) -> Result<usize, PersonalTokenError>;

    /// Who a live token stands for, noting it as used at `now`. `None` for an unknown or ended one.
    async fn find(
        &self,
        token: &PersonalToken,
        now: DateTime<Utc>,
    ) -> Result<Option<PersonalTokenGrant>, PersonalTokenError>;
}

#[derive(Debug, Clone)]
struct Held {
    grant: PersonalTokenGrant,
    info: PersonalTokenInfo,
}

/// Tokens in memory, for a server without a database and for tests. Clones share state.
#[derive(Debug, Clone, Default)]
pub struct MemoryPersonalTokens {
    inner: Arc<Mutex<HashMap<[u8; 32], Held>>>,
}

impl MemoryPersonalTokens {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every key held, hex: hashes, never tokens.
    pub fn stored_keys(&self) -> Vec<String> {
        lock(&self.inner)
            .keys()
            .map(|k| k.iter().map(|b| format!("{b:02x}")).collect())
            .collect()
    }
}

#[async_trait]
impl PersonalTokens for MemoryPersonalTokens {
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
        let mut map = lock(&self.inner);
        map.retain(|_, h| h.info.expires_at > now);
        if map.values().filter(|h| h.grant.person == person).count() >= max_live {
            return Ok(None);
        }
        let info = PersonalTokenInfo {
            id: Uuid::new_v4(),
            name: name.to_owned(),
            created_at: now,
            expires_at: now + ttl,
            last_used_at: None,
        };
        map.insert(
            token.digest(),
            Held {
                grant: PersonalTokenGrant {
                    id: info.id,
                    tenant,
                    person,
                },
                info: info.clone(),
            },
        );
        Ok(Some((info, token)))
    }

    async fn list(
        &self,
        tenant: TenantId,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<Vec<PersonalTokenInfo>, PersonalTokenError> {
        let mut out: Vec<PersonalTokenInfo> = lock(&self.inner)
            .values()
            .filter(|h| {
                h.grant.tenant == tenant && h.grant.person == person && h.info.expires_at > now
            })
            .map(|h| h.info.clone())
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        Ok(out)
    }

    async fn revoke(
        &self,
        tenant: TenantId,
        person: PersonId,
        id: Uuid,
    ) -> Result<bool, PersonalTokenError> {
        let mut map = lock(&self.inner);
        let before = map.len();
        map.retain(|_, h| {
            !(h.grant.tenant == tenant && h.grant.person == person && h.info.id == id)
        });
        Ok(map.len() < before)
    }

    async fn revoke_person(&self, person: PersonId) -> Result<usize, PersonalTokenError> {
        let mut map = lock(&self.inner);
        let before = map.len();
        map.retain(|_, h| h.grant.person != person);
        Ok(before - map.len())
    }

    async fn find(
        &self,
        token: &PersonalToken,
        now: DateTime<Utc>,
    ) -> Result<Option<PersonalTokenGrant>, PersonalTokenError> {
        let mut map = lock(&self.inner);
        Ok(match map.get_mut(&token.digest()) {
            Some(h) if h.info.expires_at > now => {
                h.info.last_used_at = Some(now);
                Some(h.grant)
            }
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn t0() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
    }

    #[tokio::test]
    async fn counts_are_per_kind_key_and_day() {
        let c = MemorySignInCounts::new();
        let d1 = t0().date_naive();
        let d2 = d1.succ_opt().unwrap();
        let k = count_key("lea@example.com");
        assert!(!k.contains("lea"));
        assert_eq!(c.bump("email", &k, d1).await.unwrap(), 1);
        assert_eq!(c.bump("email", &k, d1).await.unwrap(), 2);
        assert_eq!(c.bump("ip", &k, d1).await.unwrap(), 1);
        assert_eq!(c.bump("email", &k, d2).await.unwrap(), 1, "a new day");
        assert!(c.stored_keys().iter().all(|s| !s.contains('@')));
    }

    #[tokio::test]
    async fn a_token_is_found_until_it_ends_or_is_revoked() {
        let s = MemoryPersonalTokens::new();
        let (t, p) = (TenantId::new(), PersonId::new());
        let (info, token) = s
            .create(t, p, "laptop", t0(), Duration::days(1), 2)
            .await
            .unwrap()
            .unwrap();
        assert!(token.expose().starts_with(PERSONAL_TOKEN_PREFIX));
        assert_eq!(PersonalToken::parse(token.expose()), Some(token.clone()));
        assert_eq!(PersonalToken::parse("ko_mcp_short"), None);
        assert!(format!("{token:?}").contains(".."));
        let g = s.find(&token, t0()).await.unwrap().unwrap();
        assert_eq!((g.tenant, g.person, g.id), (t, p, info.id));
        assert_eq!(
            s.list(t, p, t0()).await.unwrap()[0].last_used_at,
            Some(t0())
        );
        // The cap.
        s.create(t, p, "b", t0(), Duration::days(1), 2)
            .await
            .unwrap()
            .unwrap();
        assert!(
            s.create(t, p, "c", t0(), Duration::days(1), 2)
                .await
                .unwrap()
                .is_none()
        );
        // Expiry.
        assert!(
            s.find(&token, t0() + Duration::days(2))
                .await
                .unwrap()
                .is_none()
        );
        // Someone else cannot revoke it; its owner can.
        assert!(!s.revoke(t, PersonId::new(), info.id).await.unwrap());
        assert!(s.revoke(t, p, info.id).await.unwrap());
        assert!(s.find(&token, t0()).await.unwrap().is_none());
        assert_eq!(s.revoke_person(p).await.unwrap(), 1);
        assert!(s.stored_keys().iter().all(|k| !token.expose().contains(k)));
    }
}
