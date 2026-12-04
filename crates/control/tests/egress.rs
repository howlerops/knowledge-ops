//! Spec 0076: a tenant's model URL where a proxy is the only way out. A CONNECT proxy written
//! here records what arrives; the address check still runs before every call.
#![allow(clippy::unwrap_used)]

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ko_control::{EgressError, GuardedChat, HostPolicy, Resolver, TenantEgress};
use ko_models::{ChatModel, ChatRequest, ModelError, OpenAiCompatChat, Purpose};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct Fixed(Vec<IpAddr>);

#[async_trait]
impl Resolver for Fixed {
    async fn resolve(&self, _: &str, _: u16) -> std::io::Result<Vec<IpAddr>> {
        Ok(self.0.clone())
    }
}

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

    fn egress(&self, no_proxy: &str) -> TenantEgress {
        TenantEgress::from_values(
            Some("proxy"),
            Some(&format!("http://{}", self.addr)),
            Some(no_proxy),
        )
        .unwrap()
    }

    fn seen(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

fn guarded(base: &str, ips: &[&str], egress: TenantEgress) -> GuardedChat {
    GuardedChat::new(
        Arc::new(OpenAiCompatChat::new(base, None, "m")),
        base.to_owned(),
        false,
        HostPolicy::default(),
    )
    .with_resolver(Arc::new(Fixed(
        ips.iter().map(|i| i.parse().unwrap()).collect(),
    )))
    .with_egress(egress)
}

fn req() -> ChatRequest {
    ChatRequest::new(Purpose::Answer, "hello")
}

#[tokio::test]
async fn with_proxy_egress_the_call_goes_through_the_proxy_and_the_check_still_runs() {
    let proxy = SeenProxy::start().await;
    // A public address passes the check; the call then goes to the proxy, by NAME (the pin
    // does not hold through a proxy, and the documentation says so).
    let ok = guarded(
        "https://model.example",
        &["93.184.216.34"],
        proxy.egress(""),
    );
    let err = ok.chat(req()).await.unwrap_err();
    assert!(matches!(err, ModelError::Http(_)), "{err}");
    assert_eq!(proxy.seen(), ["CONNECT model.example:443 HTTP/1.1"]);

    // A name that resolves to the metadata address is refused before anything is sent.
    let bad = guarded(
        "https://model.example",
        &["169.254.169.254"],
        proxy.egress(""),
    );
    let err = bad.chat(req()).await.unwrap_err();
    assert!(matches!(err, ModelError::NotPermitted(_)), "{err}");
    // A mixed answer is refused too.
    let mixed = guarded(
        "https://model.example",
        &["93.184.216.34", "10.0.0.5"],
        proxy.egress(""),
    );
    assert!(matches!(
        mixed.chat(req()).await.unwrap_err(),
        ModelError::NotPermitted(_)
    ));
    assert_eq!(proxy.seen().len(), 1, "the refused calls sent nothing");
}

#[tokio::test]
async fn a_plain_http_tenant_url_is_refused_through_a_proxy() {
    let proxy = SeenProxy::start().await;
    let g = guarded("http://model.example", &["93.184.216.34"], proxy.egress(""));
    // Plain http to a public host is refused by the base URL rules already; with a private
    // self-hosted endpoint the proxy path must refuse it as well.
    assert!(matches!(
        g.chat(req()).await.unwrap_err(),
        ModelError::NotPermitted(_)
    ));
    let private = GuardedChat::new(
        Arc::new(OpenAiCompatChat::new(
            "http://model.internal:8000",
            None,
            "m",
        )),
        "http://model.internal:8000".to_owned(),
        true,
        HostPolicy {
            allow_private: true,
        },
    )
    .with_resolver(Arc::new(Fixed(vec!["10.1.2.3".parse().unwrap()])))
    .with_egress(proxy.egress(""));
    let err = private.chat(req()).await.unwrap_err();
    assert!(matches!(err, ModelError::NotPermitted(_)), "{err}");
    assert!(proxy.seen().is_empty());
}

#[tokio::test]
async fn without_a_proxy_nothing_changes() {
    // Direct egress, even with a proxy in the environment: the call is pinned to the checked
    // address and the proxy sees nothing.
    let proxy = SeenProxy::start().await;
    let g = guarded(
        "https://model.example",
        &["127.0.0.1"],
        TenantEgress::Direct {
            proxy_in_environment: true,
        },
    );
    // Loopback is refused by the address check (not self-hosted), as before spec 0076.
    assert!(matches!(
        g.chat(req()).await.unwrap_err(),
        ModelError::NotPermitted(_)
    ));
    assert!(proxy.seen().is_empty());
    assert_eq!(
        TenantEgress::default(),
        TenantEgress::Direct {
            proxy_in_environment: false
        }
    );
}

#[tokio::test]
async fn a_host_in_no_proxy_is_pinned_and_direct() {
    let proxy = SeenProxy::start().await;
    // A tiny model server on loopback; the name resolves to it and NO_PROXY names the host.
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = server.accept().await.unwrap();
        let mut buf = vec![0u8; 8192];
        let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
        let body =
            r#"{"choices":[{"message":{"content":"hi"},"finish_reason":"stop"}],"model":"m"}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = s.write_all(reply.as_bytes()).await;
    });
    let base = format!("http://model.internal:{port}");
    let g = GuardedChat::new(
        Arc::new(OpenAiCompatChat::new(base.clone(), None, "m")),
        base,
        true,
        HostPolicy {
            allow_private: true,
        },
    )
    .with_resolver(Arc::new(Fixed(vec!["127.0.0.1".parse().unwrap()])))
    .with_egress(proxy.egress(".internal"));
    assert_eq!(g.chat(req()).await.unwrap().text, "hi");
    assert!(proxy.seen().is_empty());
}

#[test]
fn the_setting_is_read_strictly() {
    let d = |p: bool| TenantEgress::Direct {
        proxy_in_environment: p,
    };
    assert_eq!(TenantEgress::from_values(None, None, None), Ok(d(false)));
    assert_eq!(
        TenantEgress::from_values(Some("direct"), Some("http://p:1"), None),
        Ok(d(true))
    );
    assert_eq!(
        TenantEgress::from_values(Some(""), Some(" "), None),
        Ok(d(false))
    );
    assert_eq!(
        TenantEgress::from_values(Some("proxy"), None, None),
        Err(EgressError::NoProxy)
    );
    assert_eq!(
        TenantEgress::from_values(Some("tunnel"), Some("http://p:1"), None),
        Err(EgressError::BadMode)
    );
    assert!(matches!(
        TenantEgress::from_values(Some("PROXY"), Some("p:3128"), Some("localhost")),
        Ok(TenantEgress::Proxy(_))
    ));
}

#[test]
fn the_settings_test_hint_names_the_cause() {
    assert!(TenantEgress::default().unreachable_detail().is_none());
    let hint = TenantEgress::Direct {
        proxy_in_environment: true,
    }
    .unreachable_detail()
    .unwrap();
    assert!(hint.contains("Direct egress is not possible"));
    assert!(hint.contains("KO_TENANT_MODEL_EGRESS=proxy"));
}
