//! Sign-in: OIDC, cookie sessions, SCIM provisioning (spec 0040).
//!
//! - [`oidc`]: discovery, authorization URL (state, nonce, PKCE S256), code exchange and
//!   full ID-token validation against the provider's JWKS.
//! - [`session`]: opaque server-side sessions; only a SHA-256 of the id is stored.
//! - [`scim`]: SCIM 2.0 Users and Groups over a small [`Directory`] trait the API implements
//!   on the graph.
//! - [`magic`] and [`mail`]: one-time sign-in links and the email that carries them (spec 0208).
//! - [`signin`]: verified email -> tenant -> person, with the refusals a person may see.
//!
//! This crate sits in the same layer as `ko-control` and `ko-graph`, so it depends on neither:
//! everything it needs from the tenant registry or the graph goes through [`Directory`].
//! Secrets (client secret, session ids, codes, tokens) have redacting `Debug` and are never
//! logged.

mod clock;
mod directory;
mod error;
mod magic;
mod mail;
mod oidc;
mod scim;
mod secret;
mod session;
mod signin;
#[cfg(feature = "testkit")]
pub mod testkit;

pub use clock::{Clock, ManualClock, SystemClock};
pub use directory::{
    DirGroup, DirUser, Directory, DirectoryError, NewUser, UserUpdate, normalize_email,
};
pub use error::{AuthError, TokenError};
pub use magic::{
    ADMIN_LINK_TTL, EMAIL_LINK_TTL, MAX_LIVE_TOKENS, MagicError, MagicGrant, MagicToken,
    MagicTokens, MemoryMagicTokens, PgMagicTokens,
};
pub use mail::{
    Mail, MailError, Mailer, RESEND_ENDPOINT, RecordingMailer, ResendMailer, sign_in_mail,
};
pub use oidc::{AuthRequest, IdClaims, OidcClient, OidcProvider};
pub use scim::{Scim, ScimConfig, ScimError, ScimReply};
pub use secret::{Secret, random_token};
pub use session::{
    ABSOLUTE_LIFETIME, IDLE_TIMEOUT, MemorySessions, Session, SessionConfig, SessionError,
    SessionId, SessionStore,
};
pub use signin::{Refusal, SignInError, SignedIn, resolve_sign_in};
