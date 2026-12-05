//! Spec 0076: calls through an egress proxy, against a CONNECT proxy written here.
//!
//! The proxy answers every CONNECT with 502 and records the request line, which is the
//! evidence of what the HTTP client sends. Nothing reaches a real host.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use ko_models::{ChatModel, ChatRequest, EgressProxy, ModelError, OpenAiCompatChat, Purpose};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn req() -> ChatRequest {
    ChatRequest::new(Purpose::Answer, "hello")
}

/// A proxy that records each request line it receives and refuses the tunnel.
struct SeenProxy {
    addr: SocketAddr,
    lines: Arc<Mutex<Vec<String>>>,
}

impl SeenProxy {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = lines.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut r = BufReader::new(s);
                    let mut line = String::new();
                    if r.read_line(&mut line).await.is_ok() {
                        seen.lock().unwrap().push(line.trim_end().to_owned());
                    }
                    let _ = r.get_mut().write_all(b"HTTP/1.1 502 refused\r\n\r\n").await;
                });
            }
        });
        Self { addr, lines }
    }

    fn egress(&self, no_proxy: &str) -> EgressProxy {
        EgressProxy::new(format!("http://{}", self.addr), no_proxy)
    }

    fn seen(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn the_proxy_receives_the_host_name_not_the_checked_address() {
    // Why the preferred design (CONNECT to the checked address) was not built: even with the
    // checked address given to the client (`chat_pinned` maps the name to it), a proxied
    // request names the host in CONNECT, so the proxy looks the name up itself.
    let proxy = SeenProxy::start().await;
    let chat = OpenAiCompatChat::new("https://model.example:8443", None, "m");
    let err = chat
        .chat_via_proxy(req(), &proxy.egress(""))
        .await
        .unwrap_err();
    assert!(matches!(err, ModelError::Http(_)), "{err}");
    assert_eq!(proxy.seen(), ["CONNECT model.example:8443 HTTP/1.1"]);
    // reqwest 0.12.28 offers no way to send an address in CONNECT and keep the name for TLS,
    // so this crate does not claim a pin through a proxy.
}

#[tokio::test]
async fn a_plain_http_tenant_url_is_refused_through_a_proxy() {
    let proxy = SeenProxy::start().await;
    let chat = OpenAiCompatChat::new("http://model.example:8000", None, "m");
    let err = chat
        .chat_via_proxy(req(), &proxy.egress(""))
        .await
        .unwrap_err();
    assert!(matches!(err, ModelError::NotPermitted(_)), "{err}");
    assert!(proxy.seen().is_empty(), "nothing was sent to the proxy");
}

#[tokio::test]
async fn a_host_in_no_proxy_is_not_sent_through_the_proxy() {
    let proxy = SeenProxy::start().await;
    let chat = OpenAiCompatChat::new("https://model.internal.example", None, "m");
    let err = chat
        .chat_via_proxy(req(), &proxy.egress(".internal.example"))
        .await
        .unwrap_err();
    assert!(matches!(err, ModelError::NotPermitted(_)), "{err}");
    assert!(proxy.seen().is_empty());
}

#[tokio::test]
async fn without_a_proxy_nothing_changes() {
    // A pinned call (no proxy) still dials the checked address and ignores a proxy that
    // exists: the proxy sees nothing.
    let proxy = SeenProxy::start().await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1},
            "model": "m",
        })))
        .expect(1)
        .mount(&server)
        .await;
    let a = *server.address();
    let chat = OpenAiCompatChat::new(
        format!("http://pinned-model.invalid:{}", a.port()),
        None,
        "m",
    );
    assert_eq!(chat.chat_pinned(req(), &[a]).await.unwrap().text, "hi");
    assert!(proxy.seen().is_empty());
}
