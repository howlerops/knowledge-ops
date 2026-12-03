//! One-time download tickets (spec 0065).
//!
//! A browser opens a download by navigating to a URL, and a navigation carries the session
//! cookie but cannot carry an `Authorization` header. A developer-token session therefore had
//! no way to save a file from the UI, and its token must never be put in a URL (history, logs,
//! `Referer`). The way out is a ticket: the page asks for one with its token
//! (`POST /v1/files/{id}/download-link`), and opens `.../content?ticket=...` once.
//!
//! A ticket is 256 random bits, kept only as its SHA-256, good for one file, one use and
//! [`TTL`]. It names no access of its own: redeeming it gives back the tenant and person that
//! asked, and the route then makes the same reads as for a bearer token (the person's own
//! view, their clearances, the item's 404 for what they may not read).
//!
//! Where tickets are kept is a [`TicketStore`] (spec 0070). With `KO_DATABASE_URL` it is
//! Postgres ([`PgTicketStore`]), so a ticket issued by one server process redeems, once, on
//! another; without it, [`MemoryTickets`], in this process only, where a ticket that meets
//! another process is simply unknown (401). Redeeming is atomic in both.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_auth::{Clock, SystemClock};
use ko_control_pg::PgTickets;
use ko_files::ItemId;
use ko_kernel::{NodeId, PersonId, TenantId};
use sha2::{Digest, Sha256};

/// How long a ticket can be redeemed.
pub const TTL: Duration = ko_control_pg::TICKET_TTL;
/// Unredeemed tickets kept at once; past this, issuing is refused until some expire.
const MAX_TICKETS: usize = ko_control_pg::MAX_TICKETS as usize;

/// Where one-time download tickets are kept.
///
/// A ticket names one file and one person of one tenant. Only its SHA-256 is stored. `take`
/// is atomic: of any number of concurrent attempts, in this process or others, at most one
/// succeeds, and a ticket that exists is gone afterwards whatever the outcome.
#[async_trait]
pub trait TicketStore: Send + Sync {
    /// A new ticket for `person` to download `item`, or `None` when there are too many open
    /// ones, the store cannot be reached or the system has no randomness.
    async fn issue(&self, tenant: TenantId, person: PersonId, item: ItemId) -> Option<String>;

    /// Spends a ticket: `Some` only for the file it was issued for and before it expired.
    /// A store that cannot be reached answers `None` (the download is refused, never opened).
    async fn take(&self, ticket: &str, item: ItemId) -> Option<(TenantId, PersonId)>;
}

#[derive(Clone, Copy)]
struct Ticket {
    tenant: TenantId,
    person: PersonId,
    item: ItemId,
    expires: DateTime<Utc>,
}

/// Tickets kept in this process (no `KO_DATABASE_URL`).
pub struct MemoryTickets {
    map: Mutex<HashMap<[u8; 32], Ticket>>,
    clock: Arc<dyn Clock>,
}

impl Default for MemoryTickets {
    fn default() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }
}

impl std::fmt::Debug for MemoryTickets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MemoryTickets")
    }
}

fn digest(ticket: &str) -> [u8; 32] {
    Sha256::digest(ticket.as_bytes()).into()
}

impl MemoryTickets {
    /// Tickets on the system clock.
    pub fn new() -> Self {
        Self::default()
    }

    /// Tickets with the time injected, so expiry is tested without anyone sleeping.
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            clock,
        }
    }
}

#[async_trait]
impl TicketStore for MemoryTickets {
    async fn issue(&self, tenant: TenantId, person: PersonId, item: ItemId) -> Option<String> {
        let token = ko_auth::random_token(32)?;
        let now = self.clock.now();
        let ttl = chrono::Duration::from_std(TTL).ok()?;
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, t| t.expires > now);
        if map.len() >= MAX_TICKETS {
            return None;
        }
        map.insert(
            digest(&token),
            Ticket {
                tenant,
                person,
                item,
                expires: now + ttl,
            },
        );
        Some(token)
    }

    async fn take(&self, ticket: &str, item: ItemId) -> Option<(TenantId, PersonId)> {
        let now = self.clock.now();
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let t = map.remove(&digest(ticket))?;
        (t.item == item && t.expires > now).then_some((t.tenant, t.person))
    }
}

/// Tickets in Postgres (`KO_DATABASE_URL`): shared by every server process on the database.
#[derive(Clone, Debug)]
pub struct PgTicketStore {
    inner: PgTickets,
}

impl PgTicketStore {
    pub fn new(inner: PgTickets) -> Self {
        Self { inner }
    }
}

#[async_trait]
impl TicketStore for PgTicketStore {
    async fn issue(&self, tenant: TenantId, person: PersonId, item: ItemId) -> Option<String> {
        match self
            .inner
            .issue(tenant, person, NodeId::from(item).as_uuid())
            .await
        {
            Ok(ticket) => ticket,
            Err(e) => {
                tracing::error!(error = %e, "download ticket issue failed");
                None
            }
        }
    }

    async fn take(&self, ticket: &str, item: ItemId) -> Option<(TenantId, PersonId)> {
        match self.inner.take(ticket, NodeId::from(item).as_uuid()).await {
            Ok(found) => found,
            Err(e) => {
                tracing::error!(error = %e, "download ticket redeem failed");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use ko_auth::ManualClock;

    use super::*;

    fn ids() -> (TenantId, PersonId, ItemId) {
        (TenantId::new(), PersonId::new(), ItemId::new())
    }

    fn store() -> (MemoryTickets, ManualClock) {
        let clock = ManualClock::new(DateTime::from_timestamp(1_800_000_000, 0).unwrap());
        (MemoryTickets::with_clock(Arc::new(clock.clone())), clock)
    }

    fn secs(n: u64) -> chrono::Duration {
        chrono::Duration::from_std(Duration::from_secs(n)).unwrap()
    }

    #[tokio::test]
    async fn a_ticket_works_once_for_its_file() {
        let (t, _) = store();
        let (tenant, person, item) = ids();
        let ticket = t.issue(tenant, person, item).await.unwrap();
        assert_eq!(t.take(&ticket, item).await, Some((tenant, person)));
        assert_eq!(t.take(&ticket, item).await, None, "single use");
    }

    #[tokio::test]
    async fn a_ticket_for_another_file_is_refused_and_spent() {
        let (t, _) = store();
        let (tenant, person, item) = ids();
        let ticket = t.issue(tenant, person, item).await.unwrap();
        assert_eq!(t.take(&ticket, ItemId::new()).await, None);
        assert_eq!(t.take(&ticket, item).await, None);
    }

    #[tokio::test]
    async fn a_ticket_expires_without_anyone_sleeping() {
        let (t, clock) = store();
        let (tenant, person, item) = ids();
        let ticket = t.issue(tenant, person, item).await.unwrap();
        let again = t.issue(tenant, person, item).await.unwrap();
        clock.advance(chrono::Duration::from_std(TTL).unwrap() - secs(1));
        assert!(t.take(&again, item).await.is_some());
        clock.advance(secs(2));
        assert_eq!(t.take(&ticket, item).await, None);
    }

    #[tokio::test]
    async fn guessing_finds_nothing_and_the_table_is_bounded() {
        let (t, clock) = store();
        let (tenant, person, item) = ids();
        assert_eq!(t.take("not-a-ticket", item).await, None);
        for _ in 0..MAX_TICKETS {
            assert!(t.issue(tenant, person, item).await.is_some());
        }
        assert!(t.issue(tenant, person, item).await.is_none());
        // Expired ones make room again.
        clock.advance(chrono::Duration::from_std(TTL).unwrap() + secs(1));
        assert!(t.issue(tenant, person, item).await.is_some());
    }

    #[tokio::test]
    async fn only_the_hash_is_kept() {
        let (t, _) = store();
        let (tenant, person, item) = ids();
        let ticket = t.issue(tenant, person, item).await.unwrap();
        let map = t.map.lock().unwrap();
        assert_eq!(map.len(), 1);
        assert!(map.contains_key(&digest(&ticket)));
    }
}
