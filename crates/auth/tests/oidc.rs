#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The relying party against an in-process fake provider that signs real JWTs.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as Span};
use ko_auth::testkit::{FakeOidc, KeyId, Signer, TokenSpec};
use ko_auth::{AuthError, ManualClock, OidcClient, TokenError};
use serde_json::json;

const NONCE: &str = "nonce-of-this-sign-in";

struct Rig {
    clock: ManualClock,
    fake: FakeOidc,
    client: OidcClient,
}

async fn rig_with(configure: impl FnOnce(&mut ko_auth::OidcProvider)) -> Rig {
    let clock = ManualClock::new(DateTime::from_timestamp(1_800_000_000, 0).unwrap());
    let fake = FakeOidc::start(Arc::new(clock.clone())).await;
    let mut provider = fake.provider();
    configure(&mut provider);
    let client = OidcClient::new(provider, "http://127.0.0.1:1/auth/callback")
        .unwrap()
        .with_clock(Arc::new(clock.clone()))
        .with_jwks_min_refresh(Duration::ZERO);
    Rig {
        clock,
        fake,
        client,
    }
}

async fn rig() -> Rig {
    rig_with(|_| {}).await
}

impl Rig {
    async fn check(&self, spec: &TokenSpec) -> Result<ko_auth::IdClaims, AuthError> {
        let token = self.fake.mint(spec);
        self.client.validate_id_token(&token, NONCE).await
    }

    async fn rejects(&self, spec: TokenSpec, expected: TokenError) {
        match self.check(&spec).await {
            Err(AuthError::Token(got)) => assert_eq!(got, expected),
            other => panic!("expected {expected:?}, got {other:?}"),
        }
    }

    /// Runs the browser leg against the fake: authorize, read the redirect.
    async fn authorize(&self, url: &str) -> (String, String) {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let response = http.get(url).send().await.unwrap();
        assert!(response.status().is_redirection(), "{}", response.status());
        let location = response.headers()["location"].to_str().unwrap().to_owned();
        let url = reqwest::Url::parse(&location).unwrap();
        let get = |k: &str| {
            url.query_pairs()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.into_owned())
                .unwrap()
        };
        (get("code"), get("state"))
    }
}

#[tokio::test]
async fn happy_path_with_pkce_state_and_nonce() {
    let r = rig().await;
    let req = r.client.begin().await.unwrap();

    let url = reqwest::Url::parse(&req.url).unwrap();
    let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["client_id"], "ko-test-client");
    assert_eq!(q["state"], req.state);
    assert_eq!(q["nonce"], req.nonce);
    assert_eq!(q["code_challenge_method"], "S256");
    assert!(q["scope"].split(' ').any(|s| s == "openid"));
    // The verifier is not in the URL; only its S256 challenge is.
    assert!(!req.url.contains(&req.code_verifier));
    assert_ne!(q["code_challenge"], req.code_verifier);
    assert!(req.code_verifier.len() >= 43);
    // Two requests never share state, nonce or verifier.
    let other = r.client.begin().await.unwrap();
    assert_ne!(req.state, other.state);
    assert_ne!(req.nonce, other.nonce);
    assert_ne!(req.code_verifier, other.code_verifier);

    let (code, state) = r.authorize(&req.url).await;
    assert_eq!(state, req.state);
    let claims = r
        .client
        .complete(&code, &req.code_verifier, &req.nonce)
        .await
        .unwrap();
    assert_eq!(claims.email, "admin@dev.example");
    assert_eq!(claims.name.as_deref(), Some("Ada Admin"));
}

#[tokio::test]
async fn a_valid_token_is_accepted_with_either_algorithm() {
    let r = rig().await;
    let claims = r.check(&r.fake.spec(NONCE)).await.unwrap();
    assert_eq!(claims.email, "admin@dev.example");
    r.fake.use_rsa();
    assert_eq!(r.fake.current_key(), KeyId::Rs1);
    let claims = r.check(&r.fake.spec(NONCE)).await.unwrap();
    assert_eq!(claims.email, "admin@dev.example");
}

#[tokio::test]
async fn bad_signature() {
    let r = rig().await;
    let mut spec = r.fake.spec(NONCE);
    spec.signer = Signer::ForeignKeyUnderCurrentKid;
    r.rejects(spec, TokenError::BadSignature).await;
}

#[tokio::test]
async fn a_token_cannot_bring_its_own_key() {
    let r = rig().await;
    // Signed by a key the provider does not publish, with that key embedded in the header and
    // a kid the provider has never heard of: the header is not trusted.
    let mut spec = r.fake.spec(NONCE);
    spec.signer = Signer::Key(KeyId::Es2);
    spec.header_jwk = true;
    r.rejects(spec, TokenError::UnknownKey).await;
    // Same, under a published kid: the signature does not verify.
    let mut spec = r.fake.spec(NONCE);
    spec.signer = Signer::ForeignKeyUnderCurrentKid;
    spec.header_jwk = true;
    r.rejects(spec, TokenError::BadSignature).await;
}

#[tokio::test]
async fn wrong_issuer() {
    let r = rig().await;
    let mut spec = r.fake.spec(NONCE);
    spec.iss = "https://evil.example".to_owned();
    r.rejects(spec, TokenError::WrongIssuer).await;
    // A trailing slash is a different issuer.
    let mut spec = r.fake.spec(NONCE);
    spec.iss = format!("{}/", r.fake.issuer());
    r.rejects(spec, TokenError::WrongIssuer).await;
}

#[tokio::test]
async fn wrong_audience() {
    let r = rig().await;
    let mut spec = r.fake.spec(NONCE);
    spec.aud = json!("someone-elses-client");
    r.rejects(spec, TokenError::WrongAudience).await;
    let mut spec = r.fake.spec(NONCE);
    spec.aud = json!(["other", "also-other"]);
    r.rejects(spec, TokenError::WrongAudience).await;
    // Several audiences need `azp` to be this client; the fake sends none.
    let mut spec = r.fake.spec(NONCE);
    spec.aud = json!(["ko-test-client", "other"]);
    r.rejects(spec, TokenError::WrongAudience).await;
}

#[tokio::test]
async fn expired() {
    let r = rig().await;
    let now = r.clock.now_ts();
    let mut spec = r.fake.spec(NONCE);
    spec.iat = now - 7200;
    spec.exp = now - 3600;
    r.rejects(spec, TokenError::Expired).await;
    // Inside the 60 s skew it still passes; at the edge it does not.
    let mut spec = r.fake.spec(NONCE);
    spec.exp = now - 30;
    r.check(&spec).await.unwrap();
    spec.exp = now - 60;
    r.rejects(spec, TokenError::Expired).await;
    // A token that was valid expires as the clock moves.
    let spec = r.fake.spec(NONCE);
    let token = r.fake.mint(&spec);
    r.client.validate_id_token(&token, NONCE).await.unwrap();
    r.clock.advance(Span::seconds(300 + 61));
    assert!(matches!(
        r.client.validate_id_token(&token, NONCE).await,
        Err(AuthError::Token(TokenError::Expired))
    ));
}

#[tokio::test]
async fn issued_in_the_future() {
    let r = rig().await;
    let now = r.clock.now_ts();
    let mut spec = r.fake.spec(NONCE);
    spec.iat = now + 3600;
    spec.exp = now + 7200;
    r.rejects(spec, TokenError::IssuedInFuture).await;
    // 60 s of skew is allowed, 61 is not.
    let mut spec = r.fake.spec(NONCE);
    spec.iat = now + 60;
    r.check(&spec).await.unwrap();
    spec.iat = now + 61;
    r.rejects(spec, TokenError::IssuedInFuture).await;
}

#[tokio::test]
async fn wrong_or_missing_nonce() {
    let r = rig().await;
    let spec = r.fake.spec("a-nonce-from-another-sign-in");
    r.rejects(spec, TokenError::NonceMismatch).await;
    let mut spec = r.fake.spec(NONCE);
    spec.nonce = None;
    r.rejects(spec, TokenError::NonceMismatch).await;
    // An empty expected nonce never matches anything.
    let token = r.fake.mint(&r.fake.spec(""));
    assert!(matches!(
        r.client.validate_id_token(&token, "").await,
        Err(AuthError::Token(TokenError::NonceMismatch))
    ));
}

#[tokio::test]
async fn alg_none_is_rejected() {
    let r = rig().await;
    let mut spec = r.fake.spec(NONCE);
    spec.signer = Signer::NoneAlg;
    r.rejects(spec, TokenError::UnsupportedAlgorithm).await;
}

#[tokio::test]
async fn hs256_signed_with_the_public_key_is_rejected() {
    for rsa in [false, true] {
        let r = rig().await;
        if rsa {
            r.fake.use_rsa();
        }
        let mut spec = r.fake.spec(NONCE);
        spec.signer = Signer::Hs256WithPublicKey;
        r.rejects(spec, TokenError::UnsupportedAlgorithm).await;
    }
}

#[tokio::test]
async fn unverified_email() {
    let r = rig().await;
    let mut spec = r.fake.spec(NONCE);
    spec.email_verified = Some(json!(false));
    r.rejects(spec, TokenError::UnverifiedEmail).await;
    // Absent, a string that is not "true", or null: not verified.
    for v in [
        None,
        Some(json!("false")),
        Some(json!(null)),
        Some(json!(1)),
    ] {
        let mut spec = r.fake.spec(NONCE);
        spec.email_verified = v;
        r.rejects(spec, TokenError::UnverifiedEmail).await;
    }
    // No email at all.
    let mut spec = r.fake.spec(NONCE);
    spec.email = None;
    r.rejects(spec, TokenError::MissingClaim).await;
}

#[tokio::test]
async fn domain_not_allowed() {
    let r = rig_with(|p| p.allowed_domains = vec!["corp.example".to_owned()]).await;
    r.fake.set_identity("mallory@evil.example", "Mallory", true);
    r.rejects(r.fake.spec(NONCE), TokenError::DomainNotAllowed)
        .await;
    // A look-alike suffix is not the domain.
    r.fake
        .set_identity("mallory@notcorp.example", "Mallory", true);
    r.rejects(r.fake.spec(NONCE), TokenError::DomainNotAllowed)
        .await;
    r.fake.set_identity("Lea@Corp.Example", "Lea", true);
    let claims = r.check(&r.fake.spec(NONCE)).await.unwrap();
    assert_eq!(claims.email, "lea@corp.example");
}

#[tokio::test]
async fn pkce_verifier_is_required_and_checked() {
    let r = rig().await;
    let req = r.client.begin().await.unwrap();
    let (code, _) = r.authorize(&req.url).await;

    // Without a verifier the client does not even call the provider.
    for empty in ["", "short"] {
        assert!(matches!(
            r.client.exchange_code(&code, empty).await,
            Err(AuthError::MissingVerifier)
        ));
    }
    assert_eq!(r.fake.token_hits(), 0);

    // A verifier that does not match the challenge: the provider refuses.
    let wrong = "w".repeat(43);
    assert!(matches!(
        r.client.exchange_code(&code, &wrong).await,
        Err(AuthError::Provider(_))
    ));
    // The refused attempt burned the code (a code is single use); a fresh one with the right
    // verifier works once and only once.
    let (code, _) = r.authorize(&req.url).await;
    r.client
        .complete(&code, &req.code_verifier, &req.nonce)
        .await
        .unwrap();
    assert!(matches!(
        r.client.exchange_code(&code, &req.code_verifier).await,
        Err(AuthError::Provider(_))
    ));
}

#[tokio::test]
async fn jwks_rotation_refreshes_on_an_unknown_kid() {
    let r = rig().await;
    r.check(&r.fake.spec(NONCE)).await.unwrap();
    assert_eq!(r.fake.jwks_hits(), 1);
    // Cached: no second fetch for the same key.
    r.check(&r.fake.spec(NONCE)).await.unwrap();
    assert_eq!(r.fake.jwks_hits(), 1);

    r.fake.rotate();
    assert_eq!(r.fake.current_key(), KeyId::Es2);
    r.check(&r.fake.spec(NONCE)).await.unwrap();
    assert_eq!(r.fake.jwks_hits(), 2);

    // The retired key is gone from the provider's set: its tokens are refused now.
    let mut old = r.fake.spec(NONCE);
    old.signer = Signer::Key(KeyId::Es1);
    r.rejects(old, TokenError::UnknownKey).await;
}

#[tokio::test]
async fn unknown_kids_cannot_make_the_server_hammer_the_provider() {
    let clock = ManualClock::new(DateTime::from_timestamp(1_800_000_000, 0).unwrap());
    let fake = FakeOidc::start(Arc::new(clock.clone())).await;
    let client = OidcClient::new(fake.provider(), "http://127.0.0.1:1/auth/callback")
        .unwrap()
        .with_clock(Arc::new(clock.clone()));
    let token = |fake: &FakeOidc| fake.mint(&fake.spec(NONCE));
    client
        .validate_id_token(&token(&fake), NONCE)
        .await
        .unwrap();
    assert_eq!(fake.jwks_hits(), 1);

    fake.rotate();
    // Inside the default 30 s window the new key is not fetched (and so not accepted yet).
    for _ in 0..5 {
        assert!(matches!(
            client.validate_id_token(&token(&fake), NONCE).await,
            Err(AuthError::Token(TokenError::UnknownKey))
        ));
    }
    assert_eq!(fake.jwks_hits(), 1);
    clock.advance(Span::seconds(31));
    client
        .validate_id_token(&token(&fake), NONCE)
        .await
        .unwrap();
    assert_eq!(fake.jwks_hits(), 2);
}

#[tokio::test]
async fn configuration_and_discovery_are_checked() {
    let r = rig().await;
    // Plain http to a remote host is refused at construction.
    let p = ko_auth::OidcProvider::new("http://idp.example.com", "c");
    assert!(matches!(
        OidcClient::new(p, "https://app.example.com/auth/callback"),
        Err(AuthError::Config(_))
    ));
    let p = ko_auth::OidcProvider::new("https://idp.example.com", "c");
    assert!(matches!(
        OidcClient::new(p, "http://app.example.com/auth/callback"),
        Err(AuthError::Config(_))
    ));
    // A provider configured with an issuer the discovery document does not claim.
    let mut p = r.fake.provider();
    p.issuer = format!("{}/", r.fake.issuer());
    let client = OidcClient::new(p, "http://127.0.0.1:1/auth/callback").unwrap();
    assert!(matches!(client.begin().await, Err(AuthError::Provider(_))));
}

#[tokio::test]
async fn the_client_secret_never_prints() {
    let r = rig().await;
    let shown = format!("{:?} {:?}", r.client, r.client.provider());
    assert!(!shown.contains(ko_auth::testkit::CLIENT_SECRET), "{shown}");
}

trait Ts {
    fn now_ts(&self) -> i64;
}
impl Ts for ManualClock {
    fn now_ts(&self) -> i64 {
        use ko_auth::Clock;
        self.now().timestamp()
    }
}
