//! Static serving of the built web UI on the API's own origin (spec 0035).
//!
//! The UI (`apps/ui`, built with nsh) calls the API with relative URLs and keeps its bearer
//! token in memory, so it must be served from the same origin as `/v1/*`. This module is the
//! router's fallback: anything the API routes did not match is looked up as a file under the
//! UI directory, and a path that names no file (a deep link such as `/t/<id>`) gets
//! `index.html`. `/v1/*`, `/mcp` and `/healthz` never fall through to the UI: an unknown path
//! under them is the API's JSON 404.
//!
//! A person with dev access whose session is switched to a canary bundle (spec 0100, see
//! `dev/canary.rs`) gets the files of that bundle instead, with `Cache-Control: no-store` and
//! `X-KO-Canary: <id>`. The API's own paths are decided first and are never served from a bundle.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::dev::{ActiveCanary, active_canary};
use crate::error::ApiError;
use crate::{ApiExtras, ApiState};

/// The content-security policy of every UI response.
///
/// Each directive was tried out by removing it and running the app in Chromium (sign in, ask,
/// read the answer; see ADR 0008). Needed: `script-src 'unsafe-inline'` because the runtime
/// injects an inline import map whose content differs on every load (so no hash or nonce can
/// name it), `blob:` because it then loads the app code from a blob URL, `'wasm-unsafe-eval'`
/// to compile its WebAssembly module, and `connect-src 'self'` for the wasm, the data files and
/// the API (nothing else is reachable). Not needed, so not granted: `'unsafe-eval'`, inline
/// styles (nsh sets styles through the CSSOM, which `style-src 'self'` allows), images, fonts
/// and workers (`default-src 'none'` covers them). `manifest-src` lets the browser read the
/// web manifest; nothing may frame the page or change its base URL.
pub const UI_CSP: &str = "default-src 'none'; \
script-src 'self' 'wasm-unsafe-eval' blob: 'unsafe-inline'; \
style-src 'self'; \
connect-src 'self'; \
manifest-src 'self'; \
base-uri 'none'; \
form-action 'none'; \
frame-ancestors 'none'";

/// Why the UI directory cannot be served. A startup error, not a silent 404.
#[derive(Debug, thiserror::Error)]
pub enum UiError {
    #[error("the UI directory {0} does not exist or is not a directory")]
    NotADirectory(PathBuf),
    #[error("the UI directory {0} has no index.html")]
    NoIndex(PathBuf),
}

/// A directory of built UI files, checked once at startup.
#[derive(Debug)]
pub(crate) struct UiFiles {
    root: PathBuf,
}

impl UiFiles {
    pub(crate) fn open(dir: &Path) -> Result<Arc<Self>, UiError> {
        let root =
            std::fs::canonicalize(dir).map_err(|_| UiError::NotADirectory(dir.to_owned()))?;
        if !root.is_dir() {
            return Err(UiError::NotADirectory(dir.to_owned()));
        }
        if !root.join("index.html").is_file() {
            return Err(UiError::NoIndex(dir.to_owned()));
        }
        Ok(Arc::new(Self { root }))
    }
}

/// The paths that belong to the API and never fall through to the UI.
pub(crate) fn is_api_path(path: &str) -> bool {
    path == "/healthz"
        || path.starts_with("/healthz/")
        || path == "/mcp"
        || path.starts_with("/mcp/")
        || path == "/v1"
        || path.starts_with("/v1/")
        || path == "/auth"
        || path.starts_with("/auth/")
        || path == "/scim"
        || path.starts_with("/scim/")
}

/// The request path as a relative file path, or `None` when it is not a safe one (a `..`,
/// a backslash, a NUL or an escape that does not decode).
fn relative_path(raw: &str) -> Option<PathBuf> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    if decoded.contains(['\\', '\0']) {
        return None;
    }
    let mut rel = PathBuf::new();
    for part in decoded.split('/').filter(|p| !p.is_empty()) {
        match Path::new(part).components().next() {
            Some(Component::Normal(_)) if Path::new(part).components().count() == 1 => {
                rel.push(part);
            }
            _ => return None,
        }
    }
    Some(rel)
}

fn content_type(file: &Path) -> &'static str {
    match file
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Content-hashed files (`app.7ac283be7f.js`) never change under their name.
fn is_hashed(file: &Path) -> bool {
    let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let parts: Vec<&str> = name.split('.').collect();
    parts.len() >= 3
        && parts[1..parts.len() - 1]
            .iter()
            .any(|p| (8..=64).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn cache_control(file: &Path) -> &'static str {
    if is_hashed(file) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

/// True when the client's `Accept-Encoding` lists the coding (and does not refuse it).
fn accepts(headers: &HeaderMap, coding: &str) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|item| {
            let mut parts = item.split(';');
            let name = parts.next().unwrap_or("").trim();
            let refused = parts.any(|p| {
                let p = p.trim();
                p == "q=0" || p == "q=0.0" || p == "q=0.00" || p == "q=0.000"
            });
            name.eq_ignore_ascii_case(coding) && !refused
        })
}

fn secure(mut response: Response) -> Response {
    let h = response.headers_mut();
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(UI_CSP),
    );
    // Spec 0213: the page may ask for the microphone (speaking into the composer); nothing
    // framed or embedded may.
    h.insert(
        header::HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("microphone=(self)"),
    );
    response
}

pub(crate) async fn regular_file(root: &Path, candidate: &Path) -> Option<PathBuf> {
    // Resolve symlinks and refuse anything that leaves the UI directory.
    let real = tokio::fs::canonicalize(candidate).await.ok()?;
    if !real.starts_with(root) {
        return None;
    }
    let meta = tokio::fs::metadata(&real).await.ok()?;
    meta.is_file().then_some(real)
}

async fn file_response(root: &Path, file: &Path, headers: &HeaderMap) -> Option<Response> {
    // A precompressed sibling wins when the client takes that coding. It is held to the same
    // rule as any file: its real path must stay inside the directory.
    for (coding, ext) in [("br", "br"), ("gzip", "gz")] {
        if accepts(headers, coding) {
            let mut name = file.as_os_str().to_owned();
            name.push(format!(".{ext}"));
            let sibling = PathBuf::from(name);
            if let Some(real) = regular_file(root, &sibling).await
                && let Ok(bytes) = tokio::fs::read(&real).await
            {
                return Some(build(file, bytes, Some(coding)));
            }
        }
    }
    let bytes = tokio::fs::read(file).await.ok()?;
    Some(build(file, bytes, None))
}

fn build(file: &Path, bytes: Vec<u8>, coding: Option<&str>) -> Response {
    let mut response = Response::new(Body::from(bytes));
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type(file)),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control(file)),
    );
    h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if let Some(c) = coding {
        h.insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static(c_static(c)),
        );
    }
    response
}

fn c_static(coding: &str) -> &'static str {
    if coding == "br" { "br" } else { "gzip" }
}

/// The router fallback: a file, `index.html` for a deep link, or the API's 404. For a person
/// switched to a canary they may use now, the same from that bundle.
pub(crate) async fn respond(
    files: Arc<UiFiles>,
    state: ApiState,
    extras: Arc<ApiExtras>,
    request: axum::extract::Request,
) -> Response {
    let (mut parts, _body) = request.into_parts();
    let (method, uri, headers) = (
        parts.method.clone(),
        parts.uri.clone(),
        parts.headers.clone(),
    );
    let path = uri.path();
    if is_api_path(path) {
        return ApiError::not_found().into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        let mut r = ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "method not allowed",
        )
        .into_response();
        r.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return r;
    }
    // A canary only for a request that carries the cookie, and only when every check passes.
    let canary = active_canary(&state, &extras, &mut parts).await;
    let root = canary.as_ref().map_or(&files.root, |c| &c.root);
    let response = serve(root, path, &headers).await;
    match canary {
        Some(c) => mark_canary(response, &c),
        None => response,
    }
}

/// The UI's own files, with no canary: what [`crate::early`] serves before the server is ready.
pub(crate) async fn serve_plain(files: &UiFiles, path: &str, headers: &HeaderMap) -> Response {
    serve(&files.root, path, headers).await
}

/// A bundle's response is never cached and says which bundle it came from.
fn mark_canary(mut response: Response, canary: &ActiveCanary) -> Response {
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(id) = HeaderValue::from_str(&canary.id) {
        h.insert("x-ko-canary", id);
    }
    response
}

async fn serve(root: &Path, path: &str, headers: &HeaderMap) -> Response {
    let Some(rel) = relative_path(path) else {
        return secure(not_found_page());
    };

    let wanted = if rel.as_os_str().is_empty() {
        None
    } else {
        regular_file(root, &root.join(&rel)).await
    };
    if let Some(file) = wanted
        && let Some(response) = file_response(root, &file, headers).await
    {
        return secure(response);
    }
    // No such file. A path that looks like a file (it has an extension) is a missing asset:
    // answering it with the app's HTML would hide a broken bundle. Anything else is a deep
    // link into the app.
    let looks_like_file = rel
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains('.'));
    if looks_like_file {
        return secure(not_found_page());
    }
    match file_response(root, &root.join("index.html"), headers).await {
        Some(mut response) => {
            // The shell of the app: never cached, so a new build is picked up at once.
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            secure(response)
        }
        None => secure(not_found_page()),
    }
}

fn not_found_page() -> Response {
    let mut r = Response::new(Body::from("not found"));
    *r.status_mut() = StatusCode::NOT_FOUND;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    r
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeSet;

    use axum::http::Request;
    use http_body_util::BodyExt;
    use ko_control::{MemoryMeter, MemoryRegistry};
    use ko_models::{MockChat, ModelSet};
    use ko_policy::PolicySet;
    use ko_skills::ActionRegistry;
    use ko_store::MemoryStore;
    use ko_worker::{FixedModels, MemoryQueue, NoConnectors, Runtime, RuntimeParts};
    use tower::ServiceExt;

    use super::*;
    use crate::{ApiState, DevTokens, router, router_with_ui};

    /// A scratch UI directory that removes itself.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("ko-ui-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(dir.join("nested")).unwrap();
            std::fs::write(dir.join("index.html"), "<!doctype html><title>app</title>").unwrap();
            std::fs::write(dir.join("index.html.br"), "BR-INDEX").unwrap();
            std::fs::write(dir.join("app.7ac283be7f.js"), "console.log(1)").unwrap();
            std::fs::write(dir.join("app.7ac283be7f.js.br"), "BR-APP").unwrap();
            std::fs::write(dir.join("app.7ac283be7f.js.gz"), "GZ-APP").unwrap();
            std::fs::write(dir.join("nsh.1e38e223c8.wasm"), [0, b'a', b's', b'm']).unwrap();
            std::fs::write(dir.join("manifest.webmanifest"), "{}").unwrap();
            std::fs::write(dir.join("nested").join("note.txt"), "hello").unwrap();
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn state() -> ApiState {
        let runtime = Runtime::new(RuntimeParts {
            store: Arc::new(MemoryStore::new()),
            registry: Arc::new(MemoryRegistry::new()),
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(FixedModels(ModelSet::offline(Arc::new(MockChat::new())))),
            queue: Arc::new(MemoryQueue::new()),
            policies: PolicySet::default_policies(),
            connectors: Arc::new(NoConnectors),
            actions: ActionRegistry::new(),
            allowed_actions: BTreeSet::new(),
            vault: None,
            index: None,
        });
        ApiState {
            runtime,
            auth: Arc::new(DevTokens::new()),
            worker_inline: true,
        }
    }

    async fn get(
        app: &axum::Router,
        method: Method,
        uri: &str,
        extra: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(uri);
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let response = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        (
            parts.status,
            parts.headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    fn header_of<'a>(h: &'a HeaderMap, name: &str) -> &'a str {
        h.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
    }

    fn app(dir: &Dir) -> axum::Router {
        router_with_ui(state(), &dir.0).unwrap()
    }

    #[tokio::test]
    async fn serves_files_and_the_index() {
        let dir = Dir::new();
        let app = app(&dir);
        let (status, h, body) = get(&app, Method::GET, "/app.7ac283be7f.js", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "console.log(1)");
        assert!(header_of(&h, "content-type").starts_with("text/javascript"));
        let (status, h, body) = get(&app, Method::GET, "/", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("<title>app</title>"));
        assert!(header_of(&h, "content-type").starts_with("text/html"));
        let (status, _, body) = get(&app, Method::GET, "/nested/note.txt", &[]).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "hello"));
        // HEAD answers with the headers.
        let (status, h, body) = get(&app, Method::HEAD, "/app.7ac283be7f.js", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.is_empty());
        assert!(header_of(&h, "content-type").starts_with("text/javascript"));
    }

    #[tokio::test]
    async fn deep_links_get_the_index() {
        let dir = Dir::new();
        let app = app(&dir);
        for path in [
            "/ask",
            "/t/2f6c0c1e-0000-4000-8000-000000000000",
            "/ontology?branch=ontology%2Fadd-renewal",
            "/nested",
        ] {
            let (status, h, body) = get(&app, Method::GET, path, &[]).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert!(body.contains("<title>app</title>"), "{path}");
            assert!(header_of(&h, "content-type").starts_with("text/html"));
            assert_eq!(header_of(&h, "cache-control"), "no-cache");
        }
        // A missing asset is a 404, not the app's HTML.
        let (status, h, body) = get(&app, Method::GET, "/app.deadbeef00.js", &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!body.contains("<title>"));
        assert_eq!(header_of(&h, "x-content-type-options"), "nosniff");
    }

    #[tokio::test]
    async fn the_api_wins_over_the_ui() {
        let dir = Dir::new();
        let app = app(&dir);
        // A real route, a missing route under /v1, /mcp and /healthz: all API answers.
        let (status, h, body) = get(&app, Method::GET, "/healthz", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("\"ok\""), "{body}");
        assert!(header_of(&h, "content-security-policy").is_empty());
        let (status, _, body) = get(&app, Method::GET, "/v1/me", &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        for path in ["/v1/nothing-here", "/v1", "/mcp/extra", "/healthz/x"] {
            let (status, h, body) = get(&app, Method::GET, path, &[]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
            assert!(body.contains("\"not_found\""), "{path}: {body}");
            assert!(header_of(&h, "content-type").starts_with("application/json"));
        }
        // The MCP route is POST-only; a GET is never the app.
        let (status, _, body) = get(&app, Method::GET, "/mcp", &[]).await;
        assert!(
            !status.is_success() && !body.contains("<title>"),
            "{status}"
        );
        // Other methods on a UI path are refused.
        let (status, h, _) = get(&app, Method::POST, "/ask", &[]).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(header_of(&h, "allow"), "GET, HEAD");
    }

    #[tokio::test]
    async fn content_types_and_caching() {
        let dir = Dir::new();
        let app = app(&dir);
        let (_, h, _) = get(&app, Method::GET, "/nsh.1e38e223c8.wasm", &[]).await;
        assert_eq!(header_of(&h, "content-type"), "application/wasm");
        assert_eq!(
            header_of(&h, "cache-control"),
            "public, max-age=31536000, immutable"
        );
        let (_, h, _) = get(&app, Method::GET, "/manifest.webmanifest", &[]).await;
        assert_eq!(header_of(&h, "content-type"), "application/manifest+json");
        assert_eq!(header_of(&h, "cache-control"), "no-cache");
        let (_, h, _) = get(&app, Method::GET, "/index.html", &[]).await;
        assert_eq!(header_of(&h, "cache-control"), "no-cache");
        let (_, h, _) = get(&app, Method::GET, "/app.7ac283be7f.js", &[]).await;
        assert_eq!(
            header_of(&h, "cache-control"),
            "public, max-age=31536000, immutable"
        );
    }

    #[tokio::test]
    async fn precompressed_siblings_follow_accept_encoding() {
        let dir = Dir::new();
        let app = app(&dir);
        let (_, h, body) = get(
            &app,
            Method::GET,
            "/app.7ac283be7f.js",
            &[("accept-encoding", "gzip, deflate, br")],
        )
        .await;
        assert_eq!(body, "BR-APP");
        assert_eq!(header_of(&h, "content-encoding"), "br");
        // The type stays the original's, and caches must key on the coding.
        assert!(header_of(&h, "content-type").starts_with("text/javascript"));
        assert_eq!(header_of(&h, "vary"), "Accept-Encoding");
        let (_, h, body) = get(
            &app,
            Method::GET,
            "/app.7ac283be7f.js",
            &[("accept-encoding", "gzip")],
        )
        .await;
        assert_eq!(body, "GZ-APP");
        assert_eq!(header_of(&h, "content-encoding"), "gzip");
        // br refused with q=0, and no header at all: the plain file.
        let (_, h, body) = get(
            &app,
            Method::GET,
            "/app.7ac283be7f.js",
            &[("accept-encoding", "br;q=0")],
        )
        .await;
        assert_eq!(body, "console.log(1)");
        assert!(h.get("content-encoding").is_none());
        let (_, h, body) = get(&app, Method::GET, "/app.7ac283be7f.js", &[]).await;
        assert_eq!(body, "console.log(1)");
        assert!(h.get("content-encoding").is_none());
        // A deep link is the compressed index too.
        let (_, h, body) = get(&app, Method::GET, "/ask", &[("accept-encoding", "br")]).await;
        assert_eq!(body, "BR-INDEX");
        assert_eq!(header_of(&h, "content-encoding"), "br");
        // A file without a sibling is served plain.
        let (_, h, body) = get(
            &app,
            Method::GET,
            "/manifest.webmanifest",
            &[("accept-encoding", "br")],
        )
        .await;
        assert_eq!(body, "{}");
        assert!(h.get("content-encoding").is_none());
    }

    #[tokio::test]
    async fn security_headers_on_ui_responses() {
        let dir = Dir::new();
        let app = app(&dir);
        for path in ["/", "/ask", "/app.7ac283be7f.js", "/missing.js"] {
            let (_, h, _) = get(&app, Method::GET, path, &[]).await;
            assert_eq!(header_of(&h, "x-content-type-options"), "nosniff", "{path}");
            assert_eq!(header_of(&h, "referrer-policy"), "no-referrer", "{path}");
            assert_eq!(header_of(&h, "x-frame-options"), "DENY", "{path}");
            assert_eq!(
                header_of(&h, "permissions-policy"),
                "microphone=(self)",
                "{path}"
            );
            let csp = header_of(&h, "content-security-policy");
            assert_eq!(csp, UI_CSP, "{path}");
            assert!(csp.contains("connect-src 'self'"));
            assert!(csp.contains("'wasm-unsafe-eval'"));
            assert!(csp.contains("default-src 'none'") && csp.contains("frame-ancestors 'none'"));
            assert!(!csp.contains("'unsafe-eval'") && !csp.contains(" * "));
        }
    }

    #[tokio::test]
    async fn paths_cannot_leave_the_directory() {
        let dir = Dir::new();
        let app = app(&dir);
        for path in [
            "/../etc/passwd",
            "/%2e%2e/etc/passwd",
            "/nested/%2e%2e/%2e%2e/etc/passwd",
            "/..%5cetc",
            "/%00",
            "/%zz",
        ] {
            let (status, _, body) = get(&app, Method::GET, path, &[]).await;
            assert!(
                status == StatusCode::NOT_FOUND || status == StatusCode::BAD_REQUEST,
                "{path}: {status}"
            );
            assert!(!body.contains("root:"), "{path}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlink_out_of_the_directory_is_not_served() {
        let dir = Dir::new();
        let outside = std::env::temp_dir().join(format!("ko-ui-outside-{}", uuid::Uuid::new_v4()));
        std::fs::write(&outside, "TOP-SECRET").unwrap();
        std::os::unix::fs::symlink(&outside, dir.0.join("leak.txt")).unwrap();
        let app = app(&dir);
        let (status, _, body) = get(&app, Method::GET, "/leak.txt", &[]).await;
        let _ = std::fs::remove_file(&outside);
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!body.contains("TOP-SECRET"));
    }

    #[test]
    fn a_missing_directory_is_a_startup_error() {
        let missing = std::env::temp_dir().join(format!("ko-ui-missing-{}", uuid::Uuid::new_v4()));
        let err = router_with_ui(state(), &missing).unwrap_err();
        assert!(matches!(err, UiError::NotADirectory(_)), "{err}");
        // A directory without index.html is not a built UI either.
        let empty = std::env::temp_dir().join(format!("ko-ui-empty-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&empty).unwrap();
        let err = router_with_ui(state(), &empty).unwrap_err();
        let _ = std::fs::remove_dir_all(&empty);
        assert!(matches!(err, UiError::NoIndex(_)), "{err}");
        // A file is not a directory.
        let file = std::env::temp_dir().join(format!("ko-ui-file-{}", uuid::Uuid::new_v4()));
        std::fs::write(&file, "x").unwrap();
        let err = router_with_ui(state(), &file).unwrap_err();
        let _ = std::fs::remove_file(&file);
        assert!(matches!(err, UiError::NotADirectory(_)), "{err}");
    }

    #[tokio::test]
    async fn serving_refuses_to_start_without_the_ui_directory() {
        let missing = std::env::temp_dir().join(format!("ko-ui-missing-{}", uuid::Uuid::new_v4()));
        let addr = "127.0.0.1:0".parse().unwrap();
        let err = crate::serve_with_ui(state(), addr, Some(missing))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("UI directory"), "{err}");
    }

    #[tokio::test]
    async fn without_a_ui_directory_the_router_is_unchanged() {
        let app = router(state());
        let (status, h, body) = get(&app, Method::GET, "/", &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("\"not_found\""));
        assert!(h.get("content-security-policy").is_none());
    }

    #[test]
    fn hashed_names_are_recognised() {
        assert!(is_hashed(Path::new("app.7ac283be7f.js")));
        assert!(is_hashed(Path::new("nsh.1e38e223c8.wasm.br")));
        assert!(!is_hashed(Path::new("index.html")));
        assert!(!is_hashed(Path::new("manifest.webmanifest")));
        assert!(!is_hashed(Path::new("deadbeef.js")));
    }
}
