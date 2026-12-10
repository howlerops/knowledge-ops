//! Interactive writes that lose the race for the head of `main` (spec 0114).
//!
//! On a store whose commit takes seconds, a request's commit often finds that another writer
//! moved the head first (`StoreError::HeadMoved`). That is a lost race, not a failure of the
//! work, so the route runs the write again against the new head instead of handing `409
//! head_moved` to the client. Past the bound the answer is `503 write_busy`, which the client
//! may retry as it is: every caller here makes sure that a write that returned `HeadMoved`
//! stored nothing, or says in its own comment what it does instead.
//!
//! The bound is that of the ledger writes ([`crate::audit::LEDGER_TRIES`]). Where the engine
//! under a route already retries a number of times, the route's own bound is divided by that
//! number, so the total number of commits tried stays of the same order.

use axum::http::StatusCode;
use ko_worker::RuntimeError;
use serde_json::json;

use crate::audit::LEDGER_TRIES;
use crate::error::ApiError;

type ApiResult<T> = Result<T, ApiError>;

/// Commits one request may try against the moving head, all layers together.
pub(crate) const WRITE_TRIES: usize = LEDGER_TRIES;

/// The route's own number of tries when the engine below it already tries `inner` times.
pub(crate) const fn outer(inner: usize) -> usize {
    WRITE_TRIES.div_ceil(inner)
}

/// `503 write_busy`: the write was not stored and may be sent again as it is.
pub(crate) fn busy() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "write_busy",
        "the change was not stored because the branch kept changing; try the request again",
    )
    .with_details(json!({ "retry_after_seconds": 1 }))
}

/// Whether `e` is only a lost race for the head.
pub(crate) fn is_head_moved(e: &RuntimeError) -> bool {
    e.is_head_moved()
}

/// The answer for an error: `503 write_busy` for a lost race that survived every retry, the
/// error's usual answer otherwise.
pub(crate) fn answer(e: RuntimeError) -> ApiError {
    if is_head_moved(&e) {
        tracing::warn!("a write kept losing the head race; answering 503");
        busy()
    } else {
        e.into()
    }
}

/// Maps the result of a write whose engine already retries a lost head race: a head race that
/// is still lost is `503 write_busy`, never `409 head_moved`. Retries nothing itself.
pub(crate) fn settled<T, E: Into<RuntimeError>>(result: Result<T, E>) -> ApiResult<T> {
    result.map_err(|e| answer(e.into()))
}

/// Runs `attempt` again while it fails only because the head moved, at most `tries` times
/// (yielding between tries so the writer that won can finish), then answers `503 write_busy`.
///
/// `attempt` must be a write that stored nothing when it returned `HeadMoved`, and that reads
/// and checks again what it depends on each time it runs (every engine call made here begins
/// on the current head and checks the caller's rights, the interview's status and the like
/// again). Any other error is returned at once, with its usual answer.
pub(crate) async fn retrying<T, E, F, Fut>(tries: usize, mut attempt: F) -> ApiResult<T>
where
    E: Into<RuntimeError>,
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
{
    for _ in 0..tries.max(1) {
        match attempt().await {
            Ok(v) => return Ok(v),
            Err(e) => {
                let e: RuntimeError = e.into();
                if !is_head_moved(&e) {
                    return Err(e.into());
                }
                tokio::task::yield_now().await;
            }
        }
    }
    tracing::warn!(tries, "a write kept losing the head race; answering 503");
    Err(busy())
}
