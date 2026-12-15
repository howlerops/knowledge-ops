//! Sending the sign-in email (spec 0208, ADR 0022).
//!
//! [`Mailer`] is what the server needs: send one message. [`ResendMailer`] talks to Resend's HTTP
//! API; [`RecordingMailer`] keeps messages in memory for tests. Nothing here logs or prints an
//! address, a link or the API key: `Debug` of every type is empty and errors are fixed text.

use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use chrono::Duration;
use serde_json::json;

use crate::secret::Secret;

/// One message. The body parts hold a link, so `Debug` prints nothing.
#[derive(Clone, PartialEq, Eq)]
pub struct Mail {
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: String,
}

impl std::fmt::Debug for Mail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Mail(..)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MailError {
    #[error("the mail provider could not be reached")]
    Unreachable,
    #[error("the mail provider refused the message")]
    Refused,
    #[error("the mail provider is limiting requests")]
    RateLimited,
}

#[async_trait]
pub trait Mailer: Send + Sync {
    async fn send(&self, mail: Mail) -> Result<(), MailError>;
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The sign-in message: one sentence, the link, when it ends, and what to do if it was not you.
/// Plain text and a minimal HTML part; no images, no tracking.
pub fn sign_in_mail(to: &str, link: &str, ttl: Duration) -> Mail {
    let minutes = ttl.num_minutes().max(1);
    let text = format!(
        "Use this link to sign in. It works once and expires in {minutes} minutes.\n\n{link}\n\n\
         If this was not you, ignore this email.\n"
    );
    let safe = escape_html(link);
    let html = format!(
        "<p>Use this link to sign in. It works once and expires in {minutes} minutes.</p>\
         <p><a href=\"{safe}\">{safe}</a></p>\
         <p>If this was not you, ignore this email.</p>"
    );
    Mail {
        to: to.to_owned(),
        subject: "Your sign-in link".to_owned(),
        text,
        html,
    }
}

/// The notice a member gets when an admin makes a sign-in link for their account (spec 0217):
/// who did it, when it ends, and what to do if it was not expected. No link is in it.
pub fn admin_link_mail(to: &str, admin_name: Option<&str>, ttl: Duration) -> Mail {
    let minutes = ttl.num_minutes().max(1);
    let who = admin_name
        .map(str::trim)
        .filter(|n| !n.is_empty() && n.len() <= 200 && !n.chars().any(char::is_control))
        .map(|n| format!("An admin of your workspace, {n},"))
        .unwrap_or_else(|| "An admin of your workspace".to_owned());
    let line = format!(
        "{who} made a sign-in link for your account. Whoever has it can sign in as you for the \
         next {minutes} minutes, once."
    );
    let text = format!("{line}\n\nIf you did not expect this, tell your admin.\n");
    let html = format!(
        "<p>{}</p><p>If you did not expect this, tell your admin.</p>",
        escape_html(&line)
    );
    Mail {
        to: to.to_owned(),
        subject: "An admin made a sign-in link for you".to_owned(),
        text,
        html,
    }
}

/// Resend (`POST https://api.resend.com/emails`, bearer key).
pub struct ResendMailer {
    client: reqwest::Client,
    key: Secret,
    from: String,
    endpoint: String,
}

impl std::fmt::Debug for ResendMailer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ResendMailer(..)")
    }
}

/// Where Resend takes messages.
pub const RESEND_ENDPOINT: &str = "https://api.resend.com/emails";

impl ResendMailer {
    /// `from` is the sender as Resend wants it (`name <address>` or an address). Fails only if the
    /// HTTP client cannot be built.
    pub fn new(key: Secret, from: impl Into<String>) -> Result<Self, MailError> {
        // No redirects: the key must never follow a redirect to another host.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(StdDuration::from_secs(10))
            .build()
            .map_err(|_| MailError::Unreachable)?;
        Ok(Self {
            client,
            key,
            from: from.into(),
            endpoint: RESEND_ENDPOINT.to_owned(),
        })
    }

    /// Another endpoint: for tests against a stub on 127.0.0.1. Never set from the environment.
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = endpoint.into();
        self
    }
}

#[async_trait]
impl Mailer for ResendMailer {
    async fn send(&self, mail: Mail) -> Result<(), MailError> {
        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(self.key.expose())
            .json(&json!({
                "from": self.from,
                "to": [mail.to],
                "subject": mail.subject,
                "text": mail.text,
                "html": mail.html,
            }))
            .send()
            .await
            // The transport error can carry the URL; it is dropped here.
            .map_err(|_| MailError::Unreachable)?;
        let status = response.status();
        if status.is_success() {
            Ok(())
        } else if status.as_u16() == 429 {
            Err(MailError::RateLimited)
        } else {
            Err(MailError::Refused)
        }
    }
}

/// Keeps what it is asked to send. Clones share the list. For tests.
#[derive(Clone, Default)]
pub struct RecordingMailer {
    sent: Arc<Mutex<Vec<Mail>>>,
    fail: bool,
}

impl std::fmt::Debug for RecordingMailer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecordingMailer(..)")
    }
}

impl RecordingMailer {
    pub fn new() -> Self {
        Self::default()
    }

    /// A mailer whose every send fails (and records nothing).
    pub fn failing() -> Self {
        Self {
            fail: true,
            ..Self::default()
        }
    }

    pub fn sent(&self) -> Vec<Mail> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
impl Mailer for RecordingMailer {
    async fn send(&self, mail: Mail) -> Result<(), MailError> {
        if self.fail {
            return Err(MailError::Unreachable);
        }
        self.sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(mail);
        Ok(())
    }
}
