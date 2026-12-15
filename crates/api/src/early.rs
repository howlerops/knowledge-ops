//! Binds the port before the server is ready, so a cold start shows the web UI sooner.
//!
//! A Machine that exits when idle (see [`crate::idle`]) is started again by the next visit, and
//! the visitor waited for the whole start before the first byte of the page arrived. With
//! [`start`] the port is bound as the process starts: the built UI files are served from then
//! on, so the browser fetches and compiles the app while the store, the control plane and the
//! tenant are still being made ready. Every other request (`/v1/*`, `/mcp`, `/auth/*`,
//! `/healthz`, anything that is not a GET or HEAD, and a request that carries the canary
//! cookie, whose answer depends on who is asking) waits until the full router is handed over
//! by [`crate::serve_with_settings`], and then gets exactly the answer it would have got had
//! it arrived later. One that waits longer than [`WAIT_FOR_READY`] gets a 503.
//!
//! Without [`start`] nothing changes: the server binds when it is ready, as before.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use tokio::sync::watch;
use tower::ServiceExt;

use crate::error::ApiError;
use crate::idle::{ServeOutcome, Shutdown, StopReason};
use crate::ui::{self, UiFiles};

/// How long a request that needs the full server waits for it before a 503.
pub const WAIT_FOR_READY: Duration = Duration::from_secs(120);

/// The port bound early, serving the UI files until the full router is ready.
pub struct EarlyServer {
    /// The address [`start`] was asked to bind, which [`take`] matches.
    asked: SocketAddr,
    addr: SocketAddr,
    ready: watch::Sender<Option<Router>>,
    shutdown: Shutdown,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

static EARLY: Mutex<Option<EarlyServer>> = Mutex::new(None);

#[derive(Clone)]
struct Gate {
    files: Option<Arc<UiFiles>>,
    ready: watch::Receiver<Option<Router>>,
}

/// Binds `addr` now and serves the UI files in `ui_dir` from it. The full router is handed
/// over by [`crate::serve_with_settings`] when it is called with the same address. A UI
/// directory that is missing or has no `index.html` is an error here, before anything is bound.
pub async fn start(
    addr: SocketAddr,
    ui_dir: Option<&std::path::Path>,
) -> std::io::Result<SocketAddr> {
    let files = match ui_dir {
        Some(dir) => Some(UiFiles::open(dir).map_err(std::io::Error::other)?),
        None => None,
    };
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let (ready, rx) = watch::channel(None);
    let shutdown = Shutdown::new();
    let gate = Gate { files, ready: rx };
    let app = Router::new().fallback(answer).with_state(gate);
    let stopping = shutdown.clone();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            stopping.triggered().await;
        })
        .await
    });
    tracing::info!(addr = %bound, "listening early: the UI is served while the server starts");
    crate::startup::mark("port bound");
    if let Ok(mut slot) = EARLY.lock() {
        *slot = Some(EarlyServer {
            asked: addr,
            addr: bound,
            ready,
            shutdown,
            task,
        });
    }
    Ok(bound)
}

/// The early server bound to `addr`, if [`start`] made one. Taken once.
pub(crate) fn take(addr: SocketAddr) -> Option<EarlyServer> {
    let mut slot = EARLY.lock().ok()?;
    if slot.as_ref().is_some_and(|e| e.asked == addr) {
        slot.take()
    } else {
        None
    }
}

/// The stop switch of the early server bound to `addr`, if there is one, so the signal handler
/// started by [`crate::serve_with`] stops it.
pub(crate) fn shutdown_for(addr: SocketAddr) -> Option<Shutdown> {
    let slot = EARLY.lock().ok()?;
    slot.as_ref()
        .filter(|e| e.asked == addr)
        .map(|e| e.shutdown.clone())
}

impl EarlyServer {
    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Hands `app` over, so every request from now on is answered by it, and runs until
    /// `shutdown` (the one [`shutdown_for`] gave) is triggered and the requests in flight
    /// finish, or `grace` after the trigger.
    pub(crate) async fn serve(
        self,
        app: Router,
        shutdown: Shutdown,
        grace: Duration,
    ) -> std::io::Result<ServeOutcome> {
        let _ = self.ready.send(Some(app));
        let mut task = self.task;
        let deadline = async {
            shutdown.triggered().await;
            tokio::time::sleep(grace).await;
        };
        tokio::select! {
            done = &mut task => {
                done.map_err(std::io::Error::other)??;
                let reason = shutdown.state().map(|(r, _)| r).unwrap_or(StopReason::Requested);
                Ok(ServeOutcome { reason, grace_exceeded: false })
            }
            () = deadline => {
                task.abort();
                let reason = shutdown.state().map(|(r, _)| r).unwrap_or(StopReason::Requested);
                Ok(ServeOutcome { reason, grace_exceeded: true })
            }
        }
    }
}

/// A request that can be answered from the UI files before the server is ready: a GET or HEAD
/// outside the API's paths, without the canary cookie.
fn static_now(request: &Request) -> bool {
    (request.method() == Method::GET || request.method() == Method::HEAD)
        && !ui::is_api_path(request.uri().path())
        && crate::signin::cookie_value(request.headers(), crate::dev::CANARY_COOKIE).is_none()
}

async fn answer(State(mut gate): State<Gate>, request: Request) -> Response {
    let ready = gate.ready.borrow().clone();
    if let Some(app) = ready {
        return forward(app, request).await;
    }

    if let Some(files) = &gate.files
        && static_now(&request)
    {
        return ui::serve_plain(files, request.uri().path(), request.headers()).await;
    }
    // The watch's guard is dropped here, before the request is forwarded.
    let app = match tokio::time::timeout(WAIT_FOR_READY, gate.ready.wait_for(Option::is_some)).await
    {
        Ok(Ok(app)) => app.clone(),
        _ => None,
    };
    match app {
        Some(app) => forward(app, request).await,
        None => not_ready(),
    }
}

async fn forward(app: Router, request: Request) -> Response {
    match app.oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    }
}

fn not_ready() -> Response {
    let mut r = ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "starting",
        "the server is still starting; try again in a moment",
    )
    .into_response();
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
    r
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use axum::body::Body;
    use axum::routing::get;

    async fn text(response: Response) -> (StatusCode, String) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn ui_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "<p>app</p>").unwrap();
        std::fs::write(dir.path().join("app.0123456789.js"), "js").unwrap();
        dir
    }

    fn gate(dir: &tempfile::TempDir) -> (Gate, watch::Sender<Option<Router>>) {
        let (tx, rx) = watch::channel(None);
        (
            Gate {
                files: Some(UiFiles::open(dir.path()).unwrap()),
                ready: rx,
            },
            tx,
        )
    }

    fn req(method: Method, path: &str, cookie: Option<&str>) -> Request {
        let mut b = Request::builder().method(method).uri(path);
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        b.body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn the_ui_files_are_served_before_the_server_is_ready() {
        let dir = ui_dir();
        let (gate, _tx) = gate(&dir);
        let (status, body) =
            text(answer(State(gate.clone()), req(Method::GET, "/", None)).await).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "<p>app</p>"));
        let (status, body) = text(
            answer(
                State(gate.clone()),
                req(Method::GET, "/app.0123456789.js", None),
            )
            .await,
        )
        .await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "js"));
        // A deep link is the app's page, as it is once the server is ready.
        let (status, body) =
            text(answer(State(gate), req(Method::GET, "/t/abc", None)).await).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "<p>app</p>"));
    }

    #[tokio::test]
    async fn api_requests_wait_for_the_server_and_get_its_answer() {
        let dir = ui_dir();
        for (method, path, cookie, expected) in [
            (Method::GET, "/healthz", None, "from the server"),
            (Method::GET, "/v1/me", None, "from the server"),
            (Method::POST, "/", None, "posted"),
            (Method::GET, "/", Some("ko_canary=abc"), "from the server"),
        ] {
            let (gate, tx) = gate(&dir);
            let waiting = tokio::spawn(answer(State(gate), req(method, path, cookie)));
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert!(
                !waiting.is_finished(),
                "{path} was answered before the server was ready"
            );
            let app = Router::new()
                .fallback(get(|| async { "from the server" }).post(|| async { "posted" }));
            tx.send(Some(app)).unwrap();
            let (status, body) = text(waiting.await.unwrap()).await;
            assert_eq!(
                (status, body.as_str()),
                (StatusCode::OK, expected),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn once_ready_everything_goes_to_the_server() {
        let dir = ui_dir();
        let (gate, tx) = gate(&dir);
        tx.send(Some(Router::new().fallback(get(|| async { "server" }))))
            .unwrap();
        let (_, body) = text(answer(State(gate), req(Method::GET, "/", None)).await).await;
        assert_eq!(body, "server");
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_waits_too_long_gets_a_503() {
        let dir = ui_dir();
        let (gate, _tx) = gate(&dir);
        let response = answer(State(gate), req(Method::GET, "/v1/me", None)).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(response.headers().contains_key(header::RETRY_AFTER));
    }
}
