//! Slack as a surface: interviews by direct message and questions in channels. CLOSED.
//!
//! [`router`] serves `POST /slack/events` and `POST /slack/commands` (mounted by `ko-api`).
//! Every request is verified (HMAC-SHA256 signature, five-minute clock window) before its body
//! is parsed. A Slack team maps to one tenant and a Slack user to one person through
//! [`SlackDirectory`]; every read and write then runs as that person, so Slack never widens
//! access. Channel answers use only what every member of the tenant may read
//! (`AnswerEngine::ask_public`); their follow-up context and an interview's pause are kept in the
//! graph, so both survive a restart. No message text
//! is logged and bot tokens are [`ko_auth::Secret`]s.

mod action;
mod api;
mod config;
mod conversation;
mod render;
mod replies;
mod surface;
mod verify;

pub use action::SlackPost;
pub use api::SlackError;
pub use config::{SlackConfig, SlackDirectory};
pub use conversation::{SlackEraseError, SlackErasure, erase_person, keep_exchange};
pub use replies::{SlackReplies, recorded_replies};
pub use surface::{SlackSurface, router};
