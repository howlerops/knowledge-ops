//! The scrub after an erase, driven in steps (spec 0193).
//!
//! `ko_store_pg::PgStore::scrub_step` does a bounded amount of work and holds the tenant's reads
//! and commits only inside its swap (milliseconds). This module is what keeps stepping when a
//! purge job's own time ran out: one background task per tenant in this process, which calls
//! `scrub_step` until the scrub is done. The state is in the database, so a process that dies
//! loses nothing but the batch it was copying: the next purge job (the purge check queues one for
//! an erasure that is still pending) resumes from the stored cursor, in this or another process.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ko_kernel::{TenantCtx, TenantId};
use ko_store_pg::{PgStore, ScrubStep};

/// How much of its own time one purge job spends stepping before it hands the rest to the
/// background task and reports the erasure as pending.
pub const JOB_BUDGET: Duration = Duration::from_secs(3);
/// Work of one `scrub_step` call.
pub const STEP_BUDGET: Duration = Duration::from_secs(1);
/// Pause between background steps, so the copy shares the database with the tenant's traffic.
const BACKGROUND_PAUSE: Duration = Duration::from_millis(100);
/// A snapshot that keeps the swap away is looked at again this often, this many times.
const HELD_PAUSE: Duration = Duration::from_secs(30);
const HELD_TRIES: u32 = 120;
/// Failed steps (database trouble) are retried this many times, a few seconds apart.
const ERROR_PAUSE: Duration = Duration::from_secs(5);
const ERROR_TRIES: u32 = 12;

/// The tenants whose scrub this process is stepping in the background.
#[derive(Clone, Default)]
pub struct Background {
    running: Arc<Mutex<HashSet<TenantId>>>,
}

impl Background {
    /// Starts stepping the tenant's scrub unless a task of this process already is. Returns
    /// whether one was started.
    pub fn start(&self, store: PgStore, ctx: TenantCtx) -> bool {
        let tenant = ctx.tenant();
        {
            let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if !running.insert(tenant) {
                return false;
            }
        }
        let running = Arc::clone(&self.running);
        tokio::spawn(async move {
            drive(&store, &ctx).await;
            running
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&tenant);
        });
        true
    }

    /// Whether this process is stepping the tenant's scrub in the background.
    pub fn is_running(&self, tenant: TenantId) -> bool {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&tenant)
    }
}

async fn drive(store: &PgStore, ctx: &TenantCtx) {
    let (mut held, mut failed) = (0, 0);
    loop {
        match store.scrub_step(ctx, STEP_BUDGET).await {
            Ok(ScrubStep::Done(report)) => {
                tracing::info!(
                    tenant = %ctx.tenant(),
                    bytes_before = report.bytes_before,
                    bytes_after = report.bytes_after,
                    "erasure: the scrub finished in the background; the purge check completes the erasure"
                );
                return;
            }
            Ok(ScrubStep::More(_)) => {
                failed = 0;
                tokio::time::sleep(BACKGROUND_PAUSE).await;
            }
            Ok(ScrubStep::Held(_)) => {
                held += 1;
                if held >= HELD_TRIES {
                    tracing::warn!(
                        tenant = %ctx.tenant(),
                        "erasure: an older snapshot still holds the text; the purge check retries"
                    );
                    return;
                }
                tokio::time::sleep(HELD_PAUSE).await;
            }
            Err(e) => {
                failed += 1;
                if failed >= ERROR_TRIES {
                    tracing::warn!(
                        tenant = %ctx.tenant(),
                        error = %e,
                        "erasure: the background scrub failed; the purge check retries"
                    );
                    return;
                }
                tokio::time::sleep(ERROR_PAUSE).await;
            }
        }
    }
}
