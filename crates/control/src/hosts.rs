//! Where a tenant-chosen model endpoint may point. A tenant admin enters a base URL, so the
//! server must not become a way to reach internal addresses.
//!
//! Rules (`check_base_url`, at save time; `check_resolved`, again at call time against what
//! the host name resolves to, and `GuardedChat` does so before every model call):
//!
//! - only `http`/`https`, no credentials in the URL;
//! - `https` is required, except `http` to a private host of a self-hosted endpoint;
//! - link-local (169.254.0.0/16 with the cloud metadata address, fe80::/10), unspecified,
//!   multicast, reserved and documentation ranges are never allowed;
//! - loopback, private (10/8, 172.16/12, 192.168/16, 100.64/10, fc00::/7) and the names
//!   `localhost`, `*.localhost`, `*.local`, `*.internal` are allowed only for a self-hosted
//!   endpoint on a server started with `KO_ALLOW_PRIVATE_MODEL_HOSTS=1`
//!   ([`HostPolicy::allow_private`]);
//! - IPv4 addresses embedded in IPv6 (mapped, NAT64, 6to4, compatible) are judged as the IPv4
//!   address.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use ko_models::{ChatModel, ChatRequest, ChatResponse, EgressProxy, ModelError, ProviderInfo};
use url::{Host, Url};

/// What the server operator allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostPolicy {
    /// `KO_ALLOW_PRIVATE_MODEL_HOSTS=1`: a self-hosted endpoint may be on a private address.
    pub allow_private: bool,
}

impl HostPolicy {
    /// Reads `KO_ALLOW_PRIVATE_MODEL_HOSTS` (`1` or `true`).
    pub fn from_env() -> Self {
        let on = std::env::var("KO_ALLOW_PRIVATE_MODEL_HOSTS")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "True"))
            .unwrap_or(false);
        Self { allow_private: on }
    }
}

/// How a tenant's own model URL leaves the deployment (spec 0076, `KO_TENANT_MODEL_EGRESS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TenantEgress {
    /// The default: the call dials the address that was checked (no second lookup) and does
    /// not use a proxy. `proxy_in_environment` records that `HTTPS_PROXY` is set, which makes
    /// a connection failure likely to mean that direct egress is not possible here.
    Direct { proxy_in_environment: bool },
    /// `proxy`: the call goes through the proxy, which looks the name up AGAIN, so the pin does
    /// not hold. The address is still checked before every call. The proxy must itself refuse
    /// private and link-local destinations.
    Proxy(EgressProxy),
}

impl Default for TenantEgress {
    fn default() -> Self {
        TenantEgress::Direct {
            proxy_in_environment: false,
        }
    }
}

/// Why `KO_TENANT_MODEL_EGRESS` could not be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EgressError {
    #[error("KO_TENANT_MODEL_EGRESS must be `direct` or `proxy`")]
    BadMode,
    #[error("KO_TENANT_MODEL_EGRESS=proxy needs HTTPS_PROXY (or ALL_PROXY) to be set")]
    NoProxy,
}

impl TenantEgress {
    /// Reads `KO_TENANT_MODEL_EGRESS`, `HTTPS_PROXY`/`https_proxy` (else `ALL_PROXY`/
    /// `all_proxy`) and `NO_PROXY`/`no_proxy`.
    pub fn from_env() -> Result<Self, EgressError> {
        let get = |k: &str| std::env::var(k).ok();
        Self::from_values(
            get("KO_TENANT_MODEL_EGRESS").as_deref(),
            get("HTTPS_PROXY")
                .or_else(|| get("https_proxy"))
                .or_else(|| get("ALL_PROXY"))
                .or_else(|| get("all_proxy"))
                .as_deref(),
            get("NO_PROXY").or_else(|| get("no_proxy")).as_deref(),
        )
    }

    /// [`from_env`](Self::from_env) with the values given (an empty value counts as unset).
    pub fn from_values(
        mode: Option<&str>,
        proxy: Option<&str>,
        no_proxy: Option<&str>,
    ) -> Result<Self, EgressError> {
        let proxy = proxy.map(str::trim).filter(|p| !p.is_empty());
        match mode.map(|m| m.trim().to_ascii_lowercase()).as_deref() {
            None | Some("" | "direct") => Ok(TenantEgress::Direct {
                proxy_in_environment: proxy.is_some(),
            }),
            Some("proxy") => {
                let url = proxy.ok_or(EgressError::NoProxy)?;
                // A bare `host:port` is read as an http proxy, as curl does.
                let url = if url.contains("://") {
                    url.to_owned()
                } else {
                    format!("http://{url}")
                };
                Ok(TenantEgress::Proxy(EgressProxy::new(
                    url,
                    no_proxy.unwrap_or_default(),
                )))
            }
            Some(_) => Err(EgressError::BadMode),
        }
    }

    /// What the connection test says when a call failed to connect, if this setting likely
    /// explains it. Never contains a URL.
    pub fn unreachable_detail(&self) -> Option<&'static str> {
        match self {
            TenantEgress::Direct {
                proxy_in_environment: true,
            } => Some(
                "Direct egress is not possible here: this server reaches the internet only \
                 through a proxy, and a model URL you enter is dialled directly. Ask the \
                 operator to set KO_TENANT_MODEL_EGRESS=proxy.",
            ),
            TenantEgress::Direct { .. } => None,
            TenantEgress::Proxy(_) => Some(
                "The call went through the server's egress proxy and did not get through. \
                 Check that the proxy allows this host.",
            ),
        }
    }
}

/// Why a base URL was refused. The messages never contain the URL.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BaseUrlError {
    #[error("the base URL is not a valid http(s) URL")]
    Invalid,
    #[error("the base URL must not contain credentials")]
    Credentials,
    #[error("the base URL must use https")]
    NotHttps,
    #[error("the base URL points at an address this server may not contact")]
    Blocked,
    #[error("the base URL's host could not be resolved")]
    Unresolvable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Public,
    /// Loopback and private ranges: allowed only with `private_ok`.
    Private,
    /// Never allowed.
    Never,
}

fn class_v4(a: Ipv4Addr) -> Class {
    let o = a.octets();
    match o {
        [0, ..] => Class::Never,
        [127, ..] | [10, ..] => Class::Private,
        [172, b, ..] if (16..=31).contains(&b) => Class::Private,
        [192, 168, ..] => Class::Private,
        [100, b, ..] if (64..=127).contains(&b) => Class::Private,
        [169, 254, ..] => Class::Never,
        [192, 0, 0, _] | [192, 0, 2, _] | [198, 51, 100, _] | [203, 0, 113, _] => Class::Never,
        [198, b, ..] if b == 18 || b == 19 => Class::Never,
        [b, ..] if b >= 224 => Class::Never,
        _ => Class::Public,
    }
}

fn class_v6(a: Ipv6Addr) -> Class {
    let s = a.segments();
    let embedded = |hi: u16, lo: u16| {
        let [a, b] = hi.to_be_bytes();
        let [c, d] = lo.to_be_bytes();
        class_v4(Ipv4Addr::new(a, b, c, d))
    };
    if a.is_unspecified() {
        return Class::Never;
    }
    if a.is_loopback() {
        return Class::Private;
    }
    // ::ffff:a.b.c.d (mapped) and ::a.b.c.d (compatible).
    if s[..5] == [0; 5] && (s[5] == 0xffff || s[5] == 0) {
        return embedded(s[6], s[7]);
    }
    // 64:ff9b::/96 (NAT64).
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0; 4] {
        return embedded(s[6], s[7]);
    }
    // 2002::/16 (6to4): the IPv4 address is in the next 32 bits.
    if s[0] == 0x2002 {
        return embedded(s[1], s[2]);
    }
    if s[0] & 0xfe00 == 0xfc00 {
        return Class::Private;
    }
    if s[0] & 0xffc0 == 0xfe80 || s[0] & 0xffc0 == 0xfec0 || s[0] & 0xff00 == 0xff00 {
        return Class::Never;
    }
    // 2001:db8::/32 documentation, 2001::/32 Teredo.
    if s[0] == 0x2001 && (s[1] == 0x0db8 || s[1] == 0) {
        return Class::Never;
    }
    Class::Public
}

fn class_of(ip: IpAddr) -> Class {
    match ip {
        IpAddr::V4(a) => class_v4(a),
        IpAddr::V6(a) => class_v6(a),
    }
}

/// True for loopback, private and unique-local addresses and for any address that is never
/// allowed (link-local, unspecified, multicast, reserved): anything but a public address.
pub fn is_private_ip(ip: IpAddr) -> bool {
    class_of(ip) != Class::Public
}

fn name_is_internal(name: &str) -> bool {
    let n = name.trim_end_matches('.').to_ascii_lowercase();
    n == "localhost"
        || n.ends_with(".localhost")
        || n.ends_with(".local")
        || n.ends_with(".internal")
        || n.ends_with(".localdomain")
}

fn parse(raw: &str) -> Result<(Url, Host<String>), BaseUrlError> {
    let url = Url::parse(raw.trim()).map_err(|_| BaseUrlError::Invalid)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(BaseUrlError::Invalid);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(BaseUrlError::Credentials);
    }
    let host = url.host().ok_or(BaseUrlError::Invalid)?.to_owned();
    Ok((url, host))
}

/// Checks the URL without resolving anything (save time). `self_hosted` is whether the
/// endpoint is declared self-hosted.
pub fn check_base_url(
    raw: &str,
    self_hosted: bool,
    policy: HostPolicy,
) -> Result<(), BaseUrlError> {
    let private_ok = self_hosted && policy.allow_private;
    let (url, host) = parse(raw)?;
    let https = url.scheme() == "https";
    match host {
        Host::Ipv4(a) => check_ip(IpAddr::V4(a), https, private_ok),
        Host::Ipv6(a) => check_ip(IpAddr::V6(a), https, private_ok),
        Host::Domain(d) => {
            if name_is_internal(&d) && !private_ok {
                return Err(BaseUrlError::Blocked);
            }
            // A plain-http endpoint must be provably private; for a name that is decided
            // when it is resolved (`check_resolved`), and only a private-allowed endpoint
            // may even try.
            if !https && !private_ok {
                return Err(BaseUrlError::NotHttps);
            }
            Ok(())
        }
    }
}

fn check_ip(ip: IpAddr, https: bool, private_ok: bool) -> Result<(), BaseUrlError> {
    match class_of(ip) {
        Class::Never => Err(BaseUrlError::Blocked),
        Class::Private if !private_ok => Err(BaseUrlError::Blocked),
        Class::Private => Ok(()),
        Class::Public if !https => Err(BaseUrlError::NotHttps),
        Class::Public => Ok(()),
    }
}

/// Turns a host name into the addresses a connection would use.
#[async_trait]
pub trait Resolver: Send + Sync {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<IpAddr>>;
}

/// The operating system's resolver.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

#[async_trait]
impl Resolver for SystemResolver {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<IpAddr>> {
        Ok(tokio::net::lookup_host((host, port))
            .await?
            .map(|a| a.ip())
            .collect())
    }
}

/// [`check_base_url`], then resolves the host and checks every address it resolves to (call
/// time). A name that resolves to nothing, or to any disallowed address, is refused.
pub async fn check_resolved(
    raw: &str,
    self_hosted: bool,
    policy: HostPolicy,
) -> Result<(), BaseUrlError> {
    check_resolved_with(&SystemResolver, raw, self_hosted, policy).await
}

/// [`check_resolved`] with the resolver given.
pub async fn check_resolved_with(
    resolver: &dyn Resolver,
    raw: &str,
    self_hosted: bool,
    policy: HostPolicy,
) -> Result<(), BaseUrlError> {
    resolve_checked_with(resolver, raw, self_hosted, policy)
        .await
        .map(|_| ())
}

/// [`check_resolved_with`], returning the addresses that passed (with the URL's port) so the
/// caller can connect to exactly those and look nothing up again. Empty for an address literal:
/// there is no name to resolve, and the literal itself was checked.
pub async fn resolve_checked_with(
    resolver: &dyn Resolver,
    raw: &str,
    self_hosted: bool,
    policy: HostPolicy,
) -> Result<Vec<SocketAddr>, BaseUrlError> {
    check_base_url(raw, self_hosted, policy)?;
    let private_ok = self_hosted && policy.allow_private;
    let (url, host) = parse(raw)?;
    let https = url.scheme() == "https";
    let Host::Domain(name) = host else {
        return Ok(Vec::new()); // an address literal was fully checked above
    };
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs = resolver
        .resolve(name.as_str(), port)
        .await
        .map_err(|_| BaseUrlError::Unresolvable)?;
    if addrs.is_empty() {
        return Err(BaseUrlError::Unresolvable);
    }
    for a in &addrs {
        check_ip(*a, https, private_ok)?;
    }
    Ok(addrs
        .into_iter()
        .map(|ip| SocketAddr::new(ip, port))
        .collect())
}

/// Checks the endpoint's resolved address before every call of the wrapped model and makes the
/// call connect to the addresses that passed (`ChatModel::chat_pinned`): the name is looked up
/// once per call, here, and the HTTP client does no lookup of its own and follows no redirect.
/// The wrapped model must be able to pin (`OpenAiCompatChat`); one that cannot refuses.
pub struct GuardedChat {
    inner: Arc<dyn ChatModel>,
    base_url: String,
    self_hosted: bool,
    policy: HostPolicy,
    resolver: Arc<dyn Resolver>,
    egress: TenantEgress,
}

impl GuardedChat {
    pub fn new(
        inner: Arc<dyn ChatModel>,
        base_url: String,
        self_hosted: bool,
        policy: HostPolicy,
    ) -> Self {
        Self {
            inner,
            base_url,
            self_hosted,
            policy,
            resolver: Arc::new(SystemResolver),
            // A setting that cannot be used (the server refuses to start with one) is direct.
            egress: TenantEgress::from_env().unwrap_or_default(),
        }
    }

    /// Chooses how the call leaves the deployment instead of reading the environment.
    pub fn with_egress(mut self, egress: TenantEgress) -> Self {
        self.egress = egress;
        self
    }

    /// Resolves through `resolver` instead of the system (tests).
    pub fn with_resolver(mut self, resolver: Arc<dyn Resolver>) -> Self {
        self.resolver = resolver;
        self
    }
}

#[async_trait]
impl ChatModel for GuardedChat {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        let addrs = resolve_checked_with(
            &*self.resolver,
            &self.base_url,
            self.self_hosted,
            self.policy,
        )
        .await
        .map_err(|e| ModelError::NotPermitted(e.to_string()))?;
        if let TenantEgress::Proxy(proxy) = &self.egress
            && let Ok(url) = Url::parse(&self.base_url)
            && let Some(host) = url.host_str()
            && proxy.applies_to(host)
        {
            // The address was checked above; the proxy resolves the name again.
            return self.inner.chat_via_proxy(request, proxy).await;
        }
        self.inner.chat_pinned(request, &addrs).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const OFF: HostPolicy = HostPolicy {
        allow_private: false,
    };
    const ON: HostPolicy = HostPolicy {
        allow_private: true,
    };

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
    }

    #[test]
    fn classifies_addresses() {
        for blocked in [
            "127.0.0.1",
            "127.9.9.9",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "169.254.0.1",
            "0.0.0.0",
            "100.64.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.2.1",
            "198.18.0.1",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd00:ec2::254",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::1",
            "2002:a9fe:a9fe::1",
            "2001:db8::1",
            "fec0::1",
            "::127.0.0.1",
        ] {
            assert!(is_private_ip(ip(blocked)), "{blocked}");
        }
        for open in [
            "8.8.8.8",
            "172.32.0.1",
            "172.15.0.1",
            "100.63.0.1",
            "1.1.1.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "2002:0808:0808::1",
        ] {
            assert!(!is_private_ip(ip(open)), "{open}");
        }
    }

    #[test]
    fn save_time_rules() {
        let ok = |u: &str, sh: bool, p: HostPolicy| check_base_url(u, sh, p);
        assert_eq!(ok("https://api.openai.com", false, OFF), Ok(()));
        assert_eq!(
            ok("https://api.z.ai/api/coding/paas/v4", false, OFF),
            Ok(())
        );
        assert_eq!(
            ok("http://api.openai.com", false, OFF),
            Err(BaseUrlError::NotHttps)
        );
        assert_eq!(ok("http://8.8.8.8", true, ON), Err(BaseUrlError::NotHttps));
        assert_eq!(
            ok("ftp://example.com", false, OFF),
            Err(BaseUrlError::Invalid)
        );
        assert_eq!(ok("not a url", false, OFF), Err(BaseUrlError::Invalid));
        assert_eq!(
            ok("https://u:p@example.com", false, OFF),
            Err(BaseUrlError::Credentials)
        );
        for u in [
            "https://127.0.0.1",
            "https://localhost",
            "https://foo.localhost",
            "https://[::1]",
            "https://169.254.169.254/latest",
            "https://10.0.0.5:8443",
            "https://192.168.0.9",
            "https://metadata.google.internal",
            "https://[::ffff:7f00:1]",
            "https://[fe80::1]",
            "https://0.0.0.0",
            "https://2130706433",
            "https://0x7f.1",
            "https://printer.local",
        ] {
            assert_eq!(ok(u, false, OFF), Err(BaseUrlError::Blocked), "{u}");
            // Not even a self-hosted endpoint without the operator's flag.
            assert_eq!(ok(u, true, OFF), Err(BaseUrlError::Blocked), "{u}");
            // Not a non-self-hosted endpoint with the flag.
            assert_eq!(ok(u, false, ON), Err(BaseUrlError::Blocked), "{u}");
        }
        // Self-hosted with the flag: private is fine, http too, link-local never.
        assert_eq!(ok("http://127.0.0.1:8000", true, ON), Ok(()));
        assert_eq!(ok("http://10.0.0.5:8000", true, ON), Ok(()));
        assert_eq!(ok("https://localhost:8000", true, ON), Ok(()));
        assert_eq!(ok("http://vllm.internal:8000", true, ON), Ok(()));
        assert_eq!(
            ok("http://169.254.169.254", true, ON),
            Err(BaseUrlError::Blocked)
        );
        assert_eq!(
            ok("https://[fe80::1]", true, ON),
            Err(BaseUrlError::Blocked)
        );
        assert_eq!(
            ok("http://0.0.0.0:8000", true, ON),
            Err(BaseUrlError::Blocked)
        );
    }

    /// Answers from a script: each call takes the next address list; the last repeats.
    struct Scripted(std::sync::Mutex<Vec<Vec<IpAddr>>>);

    #[async_trait]
    impl Resolver for Scripted {
        async fn resolve(&self, _host: &str, _port: u16) -> std::io::Result<Vec<IpAddr>> {
            let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
            Ok(if all.len() > 1 {
                all.remove(0)
            } else {
                all[0].clone()
            })
        }
    }

    #[tokio::test]
    async fn a_public_name_that_resolves_to_an_internal_address_is_refused_at_call_time() {
        let r = |ips: &[&str]| {
            Scripted(std::sync::Mutex::new(vec![
                ips.iter().map(|i| ip(i)).collect(),
            ]))
        };
        let go = |res: Scripted, sh, p| async move {
            check_resolved_with(&res, "https://models.example.com", sh, p).await
        };
        assert_eq!(go(r(&["8.8.8.8"]), false, OFF).await, Ok(()));
        for bad in [
            "169.254.169.254",
            "127.0.0.1",
            "10.0.0.7",
            "::1",
            "fd00:ec2::254",
            "::ffff:169.254.169.254",
        ] {
            assert_eq!(
                go(r(&[bad]), false, OFF).await,
                Err(BaseUrlError::Blocked),
                "{bad}"
            );
            // One bad address among good ones is enough.
            assert_eq!(
                go(r(&["8.8.8.8", bad]), false, OFF).await,
                Err(BaseUrlError::Blocked),
                "{bad}"
            );
        }
        // Self-hosted with the flag: private is fine, link-local never.
        assert_eq!(go(r(&["10.0.0.7"]), true, ON).await, Ok(()));
        assert_eq!(
            go(r(&["169.254.169.254"]), true, ON).await,
            Err(BaseUrlError::Blocked)
        );
        assert_eq!(
            go(r(&[]), false, OFF).await,
            Err(BaseUrlError::Unresolvable)
        );
    }

    #[tokio::test]
    async fn dns_rebinding_between_save_and_call_is_caught_on_every_call() {
        use ko_models::{MockChat, Purpose};
        let resolver = Arc::new(Scripted(std::sync::Mutex::new(vec![
            vec![ip("8.8.8.8")],
            vec![ip("169.254.169.254")],
        ])));
        let guarded = GuardedChat::new(
            Arc::new(MockChat::new().with_handler(|_| {
                Ok(ChatResponse {
                    text: "hi".into(),
                    json: None,
                    usage: ko_models::Usage::default(),
                    model: "m".into(),
                })
            })),
            "https://models.example.com".into(),
            false,
            OFF,
        )
        .with_resolver(resolver);
        let ask = || ChatRequest::new(Purpose::Summary, "hello");
        assert!(guarded.chat(ask()).await.is_ok());
        let err = guarded.chat(ask()).await.unwrap_err();
        assert!(matches!(err, ModelError::NotPermitted(_)), "{err}");
        assert!(!err.to_string().contains("models.example.com"));
    }

    #[tokio::test]
    async fn call_time_check_looks_at_the_resolved_address() {
        // `localhost` resolves to loopback: blocked without the flag, allowed with it.
        let u = "https://localhost:1";
        assert_eq!(
            check_resolved(u, false, OFF).await,
            Err(BaseUrlError::Blocked)
        );
        assert_eq!(
            check_resolved(u, true, OFF).await,
            Err(BaseUrlError::Blocked)
        );
        // http to a name that resolves privately is fine only for a private-allowed endpoint.
        assert_eq!(check_resolved("http://localhost:1", true, ON).await, Ok(()));
        assert_eq!(
            check_resolved("http://localhost:1", true, OFF).await,
            Err(BaseUrlError::Blocked)
        );
        assert_eq!(check_resolved("http://127.0.0.1:9", true, ON).await, Ok(()));
    }

    // --- spec 0071: the checked address is the dialled address -------------------------------

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const CHAT_OK: &str = r#"{"choices":[{"message":{"content":"hi"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1},"model":"m"}"#;

    /// Serves `reply` (a full HTTP response) to every connection on `addr` and counts them.
    fn serve(addr: &str, reply: String) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
        let listener = TcpListener::bind(addr).unwrap();
        let local = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let count = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                count.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (local, hits)
    }

    fn ok_reply() -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{CHAT_OK}",
            CHAT_OK.len()
        )
    }

    fn redirect_to(url: &str) -> String {
        format!(
            "HTTP/1.1 302 Found\r\nlocation: {url}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
        )
    }

    /// Counts lookups and answers from a script (the last answer repeats).
    struct Counting {
        answers: std::sync::Mutex<Vec<Vec<IpAddr>>>,
        calls: AtomicUsize,
    }

    impl Counting {
        fn new(answers: Vec<Vec<IpAddr>>) -> Arc<Self> {
            Arc::new(Self {
                answers: std::sync::Mutex::new(answers),
                calls: AtomicUsize::new(0),
            })
        }
    }

    #[async_trait]
    impl Resolver for Counting {
        async fn resolve(&self, _host: &str, _port: u16) -> std::io::Result<Vec<IpAddr>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut all = self.answers.lock().unwrap();
            Ok(if all.len() > 1 {
                all.remove(0)
            } else {
                all[0].clone()
            })
        }
    }

    fn guarded(base: &str, resolver: Arc<Counting>) -> GuardedChat {
        use ko_models::OpenAiCompatChat;
        GuardedChat::new(
            Arc::new(OpenAiCompatChat::new(base, None, "m").self_hosted(true)),
            base.to_owned(),
            true,
            ON,
        )
        .with_resolver(resolver)
    }

    fn ask() -> ChatRequest {
        ChatRequest::new(ko_models::Purpose::Summary, "hello")
    }

    #[tokio::test]
    async fn the_address_dialled_is_the_address_that_was_checked() {
        let (a, hits_a) = serve("127.0.0.1:0", ok_reply());
        // The second answer of the script is another loopback address with the same port.
        let (_, hits_b) = serve(&format!("127.0.0.2:{}", a.port()), ok_reply());
        let resolver = Counting::new(vec![vec![ip("127.0.0.1")], vec![ip("127.0.0.2")]]);
        // The name does not exist in any DNS: only the checked address can be reached.
        let chat = guarded(
            &format!("http://rebinding-model.invalid:{}", a.port()),
            resolver.clone(),
        );
        let reply = chat.chat(ask()).await.unwrap();
        assert_eq!(reply.text, "hi");
        assert_eq!(hits_a.load(Ordering::SeqCst), 1);
        assert_eq!(hits_b.load(Ordering::SeqCst), 0);
        // One lookup per call, and no second one by the client.
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_second_answer_that_is_not_allowed_is_refused_and_nothing_is_dialled() {
        let (a, hits_a) = serve("127.0.0.1:0", ok_reply());
        let resolver = Counting::new(vec![vec![ip("127.0.0.1")], vec![ip("169.254.169.254")]]);
        let chat = guarded(&format!("http://m.invalid:{}", a.port()), resolver);
        chat.chat(ask()).await.unwrap();
        let err = chat.chat(ask()).await.unwrap_err();
        assert!(matches!(err, ModelError::NotPermitted(_)), "{err}");
        assert_eq!(hits_a.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_redirect_to_a_private_address_is_refused() {
        let (target, hits_target) = serve("127.0.0.2:0", ok_reply());
        let location = format!("http://127.0.0.2:{}/v1/chat/completions", target.port());
        // A name that resolves to a checked address, and an address literal.
        for base_host in ["redirecting-model.invalid", "127.0.0.1"] {
            let (a, hits_a) = serve("127.0.0.1:0", redirect_to(&location));
            let resolver = Counting::new(vec![vec![ip("127.0.0.1")]]);
            let chat = guarded(&format!("http://{base_host}:{}", a.port()), resolver);
            let err = chat.chat(ask()).await.unwrap_err();
            assert!(matches!(err, ModelError::NotPermitted(_)), "{err}");
            assert_eq!(hits_a.load(Ordering::SeqCst), 1, "{base_host}");
        }
        assert_eq!(hits_target.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn an_address_literal_endpoint_is_dialled_without_any_lookup() {
        let (a, hits) = serve("127.0.0.1:0", ok_reply());
        let resolver = Counting::new(vec![vec![ip("8.8.8.8")]]);
        let chat = guarded(&format!("http://127.0.0.1:{}", a.port()), resolver.clone());
        chat.chat(ask()).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_provider_that_cannot_pin_is_refused_not_called_unpinned() {
        struct Plain(AtomicUsize);
        #[async_trait]
        impl ChatModel for Plain {
            fn info(&self) -> ProviderInfo {
                ProviderInfo {
                    name: "plain".into(),
                    model: "m".into(),
                    self_hosted: false,
                    covered_by_agreement: false,
                }
            }
            async fn chat(&self, _r: ChatRequest) -> Result<ChatResponse, ModelError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Err(ModelError::Scripted("called".into()))
            }
        }
        let inner = Arc::new(Plain(AtomicUsize::new(0)));
        let chat = GuardedChat::new(
            inner.clone(),
            "https://models.example.com".into(),
            false,
            OFF,
        )
        .with_resolver(Counting::new(vec![vec![ip("8.8.8.8")]]));
        let err = chat.chat(ask()).await.unwrap_err();
        assert!(matches!(err, ModelError::NotPermitted(_)), "{err}");
        assert_eq!(inner.0.load(Ordering::SeqCst), 0);
    }
}
