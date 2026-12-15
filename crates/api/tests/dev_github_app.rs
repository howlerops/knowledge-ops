//! Dispatching with a GitHub App instead of a fixed token: the server makes an installation
//! token limited to the one repository and `actions: write`, keeps it, and makes a new one
//! when GitHub refuses it. Against a loopback stub of the three GitHub endpoints.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use ko_api::{
    ChangeDispatcher, DevLane, DispatchAction, DispatchError, DispatchRequest, GithubApp,
    GithubWorkflowDispatcher, dev_from,
};
use ko_auth::Secret;
use ko_kernel::PersonId;
use serde_json::{Value, json};

const KEY: &str = include_str!("../../auth/testdata/rs1.pem");
const SECRET_MARKER: &str = "do-not-show-this";

#[derive(Clone, Debug)]
struct Hit {
    method: String,
    path: String,
    auth: String,
    body: Value,
}

#[derive(Default)]
struct Script {
    hits: Vec<Hit>,
    minted: u32,
    /// Status for the next dispatch, then 204.
    dispatch_status: Option<StatusCode>,
    /// Status for the installation lookup (200 when unset).
    installation_status: Option<StatusCode>,
}

type Shared = Arc<Mutex<Script>>;

async fn handler(
    State(s): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    let mut s = s.lock().unwrap();
    s.hits.push(Hit {
        method: method.to_string(),
        path: uri.path().to_owned(),
        auth: headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned(),
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    });
    match uri.path() {
        "/repos/acme/app/installation" => match s.installation_status {
            Some(status) => (status, format!("{{\"message\":\"{SECRET_MARKER}\"}}")),
            None => (StatusCode::OK, json!({ "id": 42 }).to_string()),
        },
        "/app/installations/42/access_tokens" => {
            s.minted += 1;
            let ends = chrono::Utc::now() + chrono::Duration::hours(1);
            (
                StatusCode::CREATED,
                json!({
                    "token": format!("ghs_install_{}", s.minted),
                    "expires_at": ends.to_rfc3339(),
                })
                .to_string(),
            )
        }
        "/repos/acme/app/actions/workflows/dev-request.yml/dispatches" => {
            let status = s.dispatch_status.take().unwrap_or(StatusCode::NO_CONTENT);
            (status, SECRET_MARKER.to_owned())
        }
        _ => (StatusCode::NOT_FOUND, String::new()),
    }
}

async fn stub() -> (String, Shared) {
    let shared: Shared = Arc::default();
    let app = Router::new().fallback(handler).with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (base, shared)
}

fn dispatcher(base: &str) -> GithubWorkflowDispatcher {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let app = GithubApp::new("12345", &Secret::new(KEY)).unwrap();
    GithubWorkflowDispatcher::with_client_and_app(
        client,
        "acme/app",
        "dev-request.yml",
        "main",
        base,
        app,
    )
    .unwrap()
}

fn request() -> DispatchRequest {
    DispatchRequest {
        request_id: "cr_1".into(),
        title: "Make the button blue".into(),
        description: "It is grey".into(),
        route: None,
        requested_by: PersonId::new(),
        action: DispatchAction::Build,
        lane: DevLane::Ui,
        iteration: 1,
        plan: String::new(),
        follow_up: String::new(),
        pointed: String::new(),
    }
}

#[tokio::test]
async fn the_app_token_is_limited_kept_and_used_for_the_dispatch() {
    let (base, s) = stub().await;
    let d = dispatcher(&base);
    d.dispatch(&request()).await.unwrap();

    let hits = s.lock().unwrap().hits.clone();
    assert_eq!(hits.len(), 3, "{hits:?}");
    // The installation is looked up and the token made with the App's JWT.
    assert_eq!(hits[0].method, "GET");
    assert_eq!(hits[0].path, "/repos/acme/app/installation");
    assert!(hits[0].auth.starts_with("Bearer ey"), "a JWT");
    assert_eq!(hits[1].method, "POST");
    assert_eq!(hits[1].path, "/app/installations/42/access_tokens");
    assert_eq!(hits[1].auth, hits[0].auth);
    // Only this repository, and only what starting a workflow needs.
    assert_eq!(
        hits[1].body,
        json!({ "repositories": ["app"], "permissions": { "actions": "write" } })
    );
    assert_eq!(hits[2].method, "POST");
    assert_eq!(
        hits[2].path,
        "/repos/acme/app/actions/workflows/dev-request.yml/dispatches"
    );
    assert_eq!(hits[2].auth, "Bearer ghs_install_1");
    assert_eq!(hits[2].body["ref"], "main");
    assert_eq!(hits[2].body["inputs"].as_object().unwrap().len(), 10);

    // The second dispatch reuses the kept token.
    d.dispatch(&request()).await.unwrap();
    let hits = s.lock().unwrap().hits.clone();
    assert_eq!(hits.len(), 4);
    assert_eq!(hits[3].auth, "Bearer ghs_install_1");
    assert!(!format!("{d:?}").contains("ghs_install"));
    assert!(!format!("{d:?}").contains("PRIVATE"));
}

#[tokio::test]
async fn a_refused_token_is_dropped_and_the_next_dispatch_makes_a_new_one() {
    let (base, s) = stub().await;
    let d = dispatcher(&base);
    d.dispatch(&request()).await.unwrap();
    s.lock().unwrap().dispatch_status = Some(StatusCode::UNAUTHORIZED);
    let e = d.dispatch(&request()).await.unwrap_err();
    assert_eq!(e, DispatchError::Refused(401));
    assert!(!e.to_string().contains(SECRET_MARKER));
    d.dispatch(&request()).await.unwrap();
    let s = s.lock().unwrap();
    assert_eq!(s.minted, 2);
    assert_eq!(s.hits.last().unwrap().auth, "Bearer ghs_install_2");
}

#[tokio::test]
async fn an_app_that_is_not_installed_is_a_refusal_with_no_body_shown() {
    let (base, s) = stub().await;
    s.lock().unwrap().installation_status = Some(StatusCode::NOT_FOUND);
    let d = dispatcher(&base);
    let e = d.dispatch(&request()).await.unwrap_err();
    assert_eq!(e, DispatchError::Refused(404));
    assert!(!e.to_string().contains(SECRET_MARKER));
    let s = s.lock().unwrap();
    // Nothing was dispatched.
    assert_eq!(s.hits.len(), 1);
}

#[test]
fn the_server_settings_take_an_app_or_a_token() {
    let with = |pairs: Vec<(&'static str, String)>| {
        move |n: &str| pairs.iter().find(|(k, _)| *k == n).map(|(_, v)| v.clone())
    };
    let repo = ("KO_DEV_REPO", "acme/app".to_owned());
    let id = ("KO_DEV_APP_ID", "12345".to_owned());
    let key = ("KO_DEV_APP_PRIVATE_KEY", KEY.to_owned());

    let ok = dev_from(&with(vec![repo.clone(), id.clone(), key.clone()])).unwrap();
    assert!(format!("{ok:?}").contains("dispatching: true"));
    // The App wins over a token when both are set.
    let ok = dev_from(&with(vec![
        repo.clone(),
        id.clone(),
        key.clone(),
        ("KO_DEV_DISPATCH_TOKEN", "t".to_owned()),
    ]))
    .unwrap();
    assert!(format!("{ok:?}").contains("dispatching: true"));

    // Half an App is an error that names the missing value, even with a token set.
    let e = dev_from(&with(vec![
        repo.clone(),
        id.clone(),
        ("KO_DEV_DISPATCH_TOKEN", "t".to_owned()),
    ]))
    .unwrap_err();
    assert!(e.0.contains("KO_DEV_APP_PRIVATE_KEY"), "{e}");
    let e = dev_from(&with(vec![repo.clone(), key.clone()])).unwrap_err();
    assert!(e.0.contains("KO_DEV_APP_ID"), "{e}");

    // A bad key or id names the variable, never the value.
    let e = dev_from(&with(vec![
        repo.clone(),
        id.clone(),
        ("KO_DEV_APP_PRIVATE_KEY", SECRET_MARKER.to_owned()),
    ]))
    .unwrap_err();
    assert!(
        e.0.contains("KO_DEV_APP_PRIVATE_KEY") && !e.0.contains(SECRET_MARKER),
        "{e}"
    );
    let e = dev_from(&with(vec![
        repo.clone(),
        ("KO_DEV_APP_ID", SECRET_MARKER.to_owned()),
        key.clone(),
    ]))
    .unwrap_err();
    assert!(
        e.0.contains("KO_DEV_APP_ID") && !e.0.contains(SECRET_MARKER),
        "{e}"
    );

    // Neither: the error names both ways.
    let e = dev_from(&with(vec![repo])).unwrap_err();
    assert!(
        e.0.contains("KO_DEV_DISPATCH_TOKEN") && e.0.contains("KO_DEV_APP_ID"),
        "{e}"
    );
}
