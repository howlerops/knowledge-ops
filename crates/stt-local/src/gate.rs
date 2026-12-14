//! One transcription at a time, live speech first (spec 0216).
//!
//! whisper.cpp uses every core the process may use, so two runs side by side are each about half
//! as fast and take twice the memory. So one runs at a time. A person waiting at the microphone
//! (an interview answer, the composer) goes first: work nobody waits on (a file or a video part,
//! read by a job) takes the gate only when no live call waits for it, and gives it up between
//! windows of audio, so a live call waits at most one window. A background call waits as long
//! as it takes; only a live call has a bounded wait (the caller's).

use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::Notify;

/// Who is waiting for the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    /// A person waits for the words (the default for a request).
    Live,
    /// A job: a file's sound, a part of a video.
    Background,
}

impl Priority {
    /// The priority of the calling task: `Background` inside `ko_models::background` (every job
    /// the worker runs), `Live` otherwise.
    pub fn of_current_task() -> Self {
        match ko_models::current_lane() {
            ko_models::Lane::Background => Priority::Background,
            ko_models::Lane::Interactive => Priority::Live,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    busy: bool,
    live_waiting: usize,
}

#[derive(Debug, Default)]
struct Inner {
    state: Mutex<State>,
    changed: Notify,
}

/// The gate. Cheap to clone (shared).
#[derive(Debug, Clone, Default)]
pub struct SpeechGate {
    inner: Arc<Inner>,
}

/// The gate, held until dropped.
#[derive(Debug)]
pub struct GatePass {
    inner: Arc<Inner>,
}

impl Drop for GatePass {
    fn drop(&mut self) {
        lock(&self.inner.state).busy = false;
        self.inner.changed.notify_waiters();
    }
}

/// Counts a live caller as waiting until it takes the gate or gives up (its future dropped).
struct Waiting<'a> {
    inner: &'a Inner,
    counted: bool,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if self.counted {
            lock(&self.inner.state).live_waiting -= 1;
            // A background caller may have been held back by this one only.
            self.inner.changed.notify_waiters();
        }
    }
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl SpeechGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Waits for the gate. A `Live` caller takes it as soon as it is free; a `Background` caller
    /// only when it is free and no live caller waits. Cancel safe: a dropped wait leaves nothing
    /// behind.
    pub async fn acquire(&self, priority: Priority) -> GatePass {
        let inner = &*self.inner;
        let mut waiting = Waiting {
            inner,
            counted: false,
        };
        if priority == Priority::Live {
            lock(&inner.state).live_waiting += 1;
            waiting.counted = true;
        }
        loop {
            // Registered before the state is looked at, so a release in between is not missed.
            let notified = inner.changed.notified();
            let mut notified = std::pin::pin!(notified);
            notified.as_mut().enable();
            {
                let mut st = lock(&inner.state);
                let may = !st.busy
                    && match priority {
                        Priority::Live => true,
                        Priority::Background => st.live_waiting == 0,
                    };
                if may {
                    st.busy = true;
                    if waiting.counted {
                        st.live_waiting -= 1;
                        waiting.counted = false;
                    }
                    return GatePass {
                        inner: self.inner.clone(),
                    };
                }
            }
            notified.await;
        }
    }

    /// Live callers waiting now (for logs and tests).
    pub fn live_waiting(&self) -> usize {
        lock(&self.inner.state).live_waiting
    }

    /// Whether a transcription holds the gate now.
    pub fn is_busy(&self) -> bool {
        lock(&self.inner.state).busy
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn live_speech_goes_before_waiting_background_work() {
        let gate = SpeechGate::new();
        // A file's first window holds the gate.
        let first = gate.acquire(Priority::Background).await;
        let order = Arc::new(Mutex::new(Vec::new()));
        // Its next window waits, and then a person speaks.
        let g = gate.clone();
        let o = order.clone();
        let background = tokio::spawn(async move {
            let pass = g.acquire(Priority::Background).await;
            o.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push("background");
            drop(pass);
        });
        settle().await;
        let g = gate.clone();
        let o = order.clone();
        let live = tokio::spawn(async move {
            let pass = g.acquire(Priority::Live).await;
            o.lock().unwrap_or_else(|e| e.into_inner()).push("live");
            drop(pass);
        });
        settle().await;
        assert_eq!(gate.live_waiting(), 1);
        drop(first);
        let joined = tokio::time::timeout(Duration::from_secs(5), async {
            let _ = live.await;
            let _ = background.await;
        })
        .await;
        assert!(joined.is_ok(), "both callers ran");
        let order = order.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(order, vec!["live", "background"]);
        assert!(!gate.is_busy());
    }

    #[tokio::test]
    async fn a_dropped_live_waiter_does_not_block_background_work() {
        let gate = SpeechGate::new();
        let held = gate.acquire(Priority::Live).await;
        // A person gives up waiting (their request timed out).
        let gave_up =
            tokio::time::timeout(Duration::from_millis(1), gate.acquire(Priority::Live)).await;
        assert!(gave_up.is_err());
        assert_eq!(gate.live_waiting(), 0);
        drop(held);
        let background =
            tokio::time::timeout(Duration::from_secs(5), gate.acquire(Priority::Background)).await;
        assert!(background.is_ok(), "background work goes once nobody waits");
    }

    #[tokio::test]
    async fn live_callers_share_one_gate_in_turn() {
        let gate = SpeechGate::new();
        let a = gate.acquire(Priority::Live).await;
        let b = tokio::time::timeout(Duration::from_millis(1), gate.acquire(Priority::Live)).await;
        assert!(b.is_err(), "one at a time");
        drop(a);
        let b = tokio::time::timeout(Duration::from_secs(5), gate.acquire(Priority::Live)).await;
        assert!(b.is_ok());
    }
}
