//! Errors. Messages are fixed text; nothing here carries a token, code or secret.

/// Why an ID token was rejected. Each variant is one check, so tests can pin each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("the ID token is not a well-formed JWT")]
    Malformed,
    #[error("the ID token is signed with an algorithm that is not accepted")]
    UnsupportedAlgorithm,
    #[error("the ID token names no known signing key")]
    UnknownKey,
    #[error("the ID token signature is not valid")]
    BadSignature,
    #[error("the ID token has the wrong issuer")]
    WrongIssuer,
    #[error("the ID token is not for this application")]
    WrongAudience,
    #[error("the ID token has expired")]
    Expired,
    #[error("the ID token was issued in the future")]
    IssuedInFuture,
    #[error("the ID token does not answer this sign-in request")]
    NonceMismatch,
    #[error("the ID token lacks a required claim")]
    MissingClaim,
    #[error("the provider has not verified the email address")]
    UnverifiedEmail,
    #[error("the email address is not in an allowed domain")]
    DomainNotAllowed,
}

impl TokenError {
    /// Stable code for logs and the sign-in page.
    pub fn code(self) -> &'static str {
        match self {
            Self::Malformed => "token_malformed",
            Self::UnsupportedAlgorithm => "token_algorithm",
            Self::UnknownKey => "token_unknown_key",
            Self::BadSignature => "token_signature",
            Self::WrongIssuer => "token_issuer",
            Self::WrongAudience => "token_audience",
            Self::Expired => "token_expired",
            Self::IssuedInFuture => "token_issued_in_future",
            Self::NonceMismatch => "token_nonce",
            Self::MissingClaim => "token_claim_missing",
            Self::UnverifiedEmail => "email_unverified",
            Self::DomainNotAllowed => "domain_not_allowed",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// The provider configuration is unusable (bad URL, plain http to a remote host).
    #[error("invalid OpenID Connect configuration: {0}")]
    Config(&'static str),
    /// Discovery, JWKS or token endpoint could not be reached or answered badly.
    #[error("the identity provider did not answer correctly: {0}")]
    Provider(&'static str),
    /// The code exchange needs the PKCE verifier from the login request.
    #[error("the PKCE verifier is missing")]
    MissingVerifier,
    #[error(transparent)]
    Token(#[from] TokenError),
    #[error("no source of randomness")]
    Random,
}
