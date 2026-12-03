//! Configuration and the identity mapping the host provides.

use async_trait::async_trait;
use ko_auth::Secret;
use ko_kernel::{PersonId, TenantId};
use url::Url;

/// How to talk to Slack and how to trust it.
#[derive(Debug, Clone)]
pub struct SlackConfig {
    /// Verifies `X-Slack-Signature`.
    pub signing_secret: Secret,
    /// Bearer token of the bot (`xoxb-...`). Never printed.
    pub bot_token: Secret,
    /// Base of the Slack Web API, normally `https://slack.com/api/`.
    pub api_base: Url,
}

/// Maps Slack identities to the company brain's. Implemented by the host.
///
/// The person lookup is by verified email match, done by the implementation. A failed lookup
/// is `None`: the surface then treats the sender as unknown and reads nothing.
#[async_trait]
pub trait SlackDirectory: Send + Sync {
    /// The one tenant a Slack team (workspace) belongs to.
    async fn tenant_for_team(&self, team_id: &str) -> Option<TenantId>;

    /// The person in `tenant` who is this Slack user.
    async fn person_for_user(&self, tenant: TenantId, slack_user_id: &str) -> Option<PersonId>;
}
