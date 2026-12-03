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
//! view, their clearances, the item's 404 for what they may not read). Tickets live in this
//! process only; developer tokens exist only on single-process dev servers, and a ticket that
//! meets another process is simply unknown (401).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ko_files::ItemId;
use ko_kernel::{PersonId, TenantId};
use sha2::{Digest, Sha256};

/// How long a ticket can be redeemed.
pub const TTL: Duration = Duration::from_secs(60);
/// Unredeemed tickets kept at once; past this, issuing is refused until some expire.
const MAX_TICKETS: usize = 4096;

#[derive(Clone, Copy)]
struct Ticket {
    tenant: TenantId,
    person: PersonId,
    item: ItemId,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct Tickets {
    map: Mutex<HashMap<[u8; 32], Ticket>>,
}

fn digest(ticket: &str) -> [u8; 32] {
    Sha256::digest(ticket.as_bytes()).into()
}

impl Tickets {
    /// The process's tickets.
    pub(crate) fn global() -> &'static Tickets {
        static TICKETS: OnceLock<Tickets> = OnceLock::new();
        TICKETS.get_or_init(Tickets::default)
    }

    /// A new ticket for `person` to download `item`, or `None` when there are too many open
    /// ones or the system has no randomness.
    pub(crate) fn issue(
        &self,
        tenant: TenantId,
        person: PersonId,
        item: ItemId,
        now: Instant,
    ) -> Option<String> {
        let token = ko_auth::random_token(32)?;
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
                expires: now + TTL,
            },
        );
        Some(token)
    }

    /// Spends a ticket. Whatever the outcome, a ticket that exists is gone afterwards: a
    /// second try, or a try for another file, finds nothing. `Some` only for the file it was
    /// issued for and before it expired.
    pub(crate) fn redeem(
        &self,
        ticket: &str,
        item: ItemId,
        now: Instant,
    ) -> Option<(TenantId, PersonId)> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let t = map.remove(&digest(ticket))?;
        (t.item == item && t.expires > now).then_some((t.tenant, t.person))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn ids() -> (TenantId, PersonId, ItemId) {
        (TenantId::new(), PersonId::new(), ItemId::new())
    }

    #[test]
    fn a_ticket_works_once_for_its_file() {
        let t = Tickets::default();
        let (tenant, person, item) = ids();
        let now = Instant::now();
        let ticket = t.issue(tenant, person, item, now).unwrap();
        assert_eq!(t.redeem(&ticket, item, now), Some((tenant, person)));
        assert_eq!(t.redeem(&ticket, item, now), None, "single use");
    }

    #[test]
    fn a_ticket_for_another_file_is_refused_and_spent() {
        let t = Tickets::default();
        let (tenant, person, item) = ids();
        let now = Instant::now();
        let ticket = t.issue(tenant, person, item, now).unwrap();
        assert_eq!(t.redeem(&ticket, ItemId::new(), now), None);
        assert_eq!(t.redeem(&ticket, item, now), None);
    }

    #[test]
    fn a_ticket_expires_without_anyone_sleeping() {
        let t = Tickets::default();
        let (tenant, person, item) = ids();
        let now = Instant::now();
        let ticket = t.issue(tenant, person, item, now).unwrap();
        assert_eq!(
            t.redeem(&ticket, item, now + TTL + Duration::from_secs(1)),
            None
        );
        let again = t.issue(tenant, person, item, now).unwrap();
        assert!(
            t.redeem(&again, item, now + TTL - Duration::from_secs(1))
                .is_some()
        );
    }

    #[test]
    fn guessing_finds_nothing_and_the_table_is_bounded() {
        let t = Tickets::default();
        let (tenant, person, item) = ids();
        let now = Instant::now();
        assert_eq!(t.redeem("not-a-ticket", item, now), None);
        for _ in 0..MAX_TICKETS {
            assert!(t.issue(tenant, person, item, now).is_some());
        }
        assert!(t.issue(tenant, person, item, now).is_none());
        // Expired ones make room again.
        assert!(
            t.issue(tenant, person, item, now + TTL + Duration::from_secs(1))
                .is_some()
        );
    }
}
