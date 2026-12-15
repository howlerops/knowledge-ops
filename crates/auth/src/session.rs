//! Server-side sessions. The cookie holds only an opaque 256-bit random id; the store keeps
//! the SHA-256 of it, so a dump of the store cannot be replayed as a cookie.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ko_kernel::{PersonId, TenantId};
use sha2::{Digest, Sha256};

use crate::clock::{Clock, SystemClock};
use crate::limits::{PersonalTokens, SignInCounts};
use crate::magic::{MagicTokens, MemoryMagicTokens};
use crate::secret::random_token;

/// A session with no request for this long is over.
pub const IDLE_TIMEOUT: Duration = Duration::hours(12);
/// No session lives longer than this, however active.
pub const ABSOLUTE_LIFETIME: Duration = Duration::days(7);

#[derive(Debug, Clone, Copy)]
pub struct SessionConfig {
    pub idle: Duration,
    pub absolute: Duration,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            idle: IDLE_TIMEOUT,
            absolute: ABSOLUTE_LIFETIME,
        }
    }
}

/// The secret id of a session: 32 random bytes, URL-safe base64 (43 characters). `Debug`
/// prints nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionId(String);

impl std::fmt::Debug for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionId(..)")
    }
}

impl SessionId {
    /// A cookie value that has the shape of an id, or `None` (so garbage never reaches the
    /// store).
    pub fn parse(raw: &str) -> Option<Self> {
        let ok = raw.len() == 43
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        ok.then(|| Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// SHA-256 of the id: what the store keeps, and a stable handle for the session that
    /// reveals nothing about the id.
    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.0.as_bytes()).into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub tenant: TenantId,
    pub person: PersonId,
    pub created_at: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    /// The absolute end (`created_at` + absolute lifetime). The idle timeout can end it sooner.
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("no source of randomness")]
    Random,
    #[error("the session store failed")]
    Backend,
}

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn create(&self, tenant: TenantId, person: PersonId) -> Result<SessionId, SessionError>;
    /// The live session for `id`, touching `last_seen`. An expired session (idle or absolute)
    /// is removed and reads as absent.
    async fn get(&self, id: &SessionId) -> Result<Option<Session>, SessionError>;
    /// True if there was such a session.
    async fn revoke(&self, id: &SessionId) -> Result<bool, SessionError>;
    /// Ends every session of the person; returns how many.
    async fn revoke_all_for(&self, person: PersonId) -> Result<usize, SessionError>;

    /// The one-time sign-in links kept where these sessions are kept (spec 0208): a store that
    /// outlives the process (Postgres) carries them in the same database, so a restart or a
    /// second process loses none and spends none twice. `None`: the host keeps them in memory.
    fn magic_tokens(&self) -> Option<Arc<dyn MagicTokens>> {
        None
    }

    /// The daily sign-in counts kept where these sessions are kept (spec 0217), so a cap holds
    /// across a restart. `None`: the host counts in memory.
    fn sign_in_counts(&self) -> Option<Arc<dyn SignInCounts>> {
        None
    }

    /// The personal MCP tokens kept where these sessions are kept (spec 0217). `None`: the host
    /// keeps them in memory.
    fn personal_tokens(&self) -> Option<Arc<dyn PersonalTokens>> {
        None
    }
}

/// In-memory sessions for the dev server and tests. Clones share state.
#[derive(Clone)]
pub struct MemorySessions {
    inner: Arc<Mutex<HashMap<[u8; 32], Session>>>,
    clock: Arc<dyn Clock>,
    config: SessionConfig,
    magic: MemoryMagicTokens,
}

impl Default for MemorySessions {
    fn default() -> Self {
        Self::new(Arc::new(SystemClock), SessionConfig::default())
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl MemorySessions {
    pub fn new(clock: Arc<dyn Clock>, config: SessionConfig) -> Self {
        Self {
            inner: Arc::default(),
            clock,
            config,
            magic: MemoryMagicTokens::new(),
        }
    }

    /// Everything the store holds as keys, hex: hashes, never ids. For tests of what a dump
    /// of the store would reveal.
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

    fn live(&self, s: &Session, now: DateTime<Utc>) -> bool {
        now < s.expires_at && now < s.last_seen + self.config.idle
    }
}

#[async_trait]
impl SessionStore for MemorySessions {
    async fn create(&self, tenant: TenantId, person: PersonId) -> Result<SessionId, SessionError> {
        let id = SessionId(random_token(32).ok_or(SessionError::Random)?);
        let now = self.clock.now();
        let mut map = lock(&self.inner);
        map.retain(|_, s| self.live(s, now));
        map.insert(
            id.digest(),
            Session {
                tenant,
                person,
                created_at: now,
                last_seen: now,
                expires_at: now + self.config.absolute,
            },
        );
        Ok(id)
    }

    async fn get(&self, id: &SessionId) -> Result<Option<Session>, SessionError> {
        let now = self.clock.now();
        let mut map = lock(&self.inner);
        let key = id.digest();
        match map.get_mut(&key) {
            None => Ok(None),
            Some(s) if !self.live(s, now) => {
                map.remove(&key);
                Ok(None)
            }
            Some(s) => {
                s.last_seen = now;
                Ok(Some(s.clone()))
            }
        }
    }

    async fn revoke(&self, id: &SessionId) -> Result<bool, SessionError> {
        Ok(lock(&self.inner).remove(&id.digest()).is_some())
    }

    async fn revoke_all_for(&self, person: PersonId) -> Result<usize, SessionError> {
        let mut map = lock(&self.inner);
        let before = map.len();
        map.retain(|_, s| s.person != person);
        Ok(before - map.len())
    }

    fn magic_tokens(&self) -> Option<Arc<dyn MagicTokens>> {
        Some(Arc::new(self.magic.clone()))
    }
}
