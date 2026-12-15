//! What sign-in and SCIM need from the tenant registry and the graph. `ko-api` implements
//! it; this crate cannot depend on either (same layer). Every call names the tenant, and an
//! implementation must never return or touch another tenant's people.

use std::collections::BTreeSet;

use async_trait::async_trait;
use ko_kernel::{PersonId, TenantId};

/// Lower case and trimmed: the form emails are compared and stored in.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_ascii_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirUser {
    pub id: PersonId,
    /// The person's email (SCIM `userName`), normalised.
    pub user_name: String,
    pub display_name: String,
    pub external_id: Option<String>,
    /// False once an identity provider has deactivated or deleted the person. They keep
    /// their place in the graph (what they wrote stays attributed) but cannot sign in.
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUser {
    pub user_name: String,
    pub display_name: String,
    pub external_id: Option<String>,
    pub active: bool,
}

/// A partial change; `None` leaves the field alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserUpdate {
    pub display_name: Option<String>,
    pub external_id: Option<Option<String>>,
    pub active: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirGroup {
    /// Opaque id chosen by the directory.
    pub id: String,
    pub display_name: String,
    pub external_id: Option<String>,
    pub members: Vec<PersonId>,
}

#[derive(Debug, thiserror::Error)]
pub enum DirectoryError {
    #[error("not found")]
    NotFound,
    #[error("already exists")]
    Conflict,
    /// A failure underneath. The text is for the log only and never reaches a response.
    #[error("directory failure: {0}")]
    Backend(String),
}

#[async_trait]
pub trait Directory: Send + Sync {
    /// The tenant whose registered domain the address belongs to (active tenants only).
    async fn tenant_for_email(&self, email: &str) -> Result<Option<TenantId>, DirectoryError>;

    /// The person whose email this is, in whichever workspace has them, whatever the email's
    /// domain (a member added by an administrator, spec 0208). A person who was deleted is not
    /// found; a deactivated one is, with `active` false. The default finds nobody, so
    /// directories that only know domains keep working.
    async fn member_by_email(
        &self,
        _email: &str,
    ) -> Result<Option<(TenantId, DirUser)>, DirectoryError> {
        Ok(None)
    }

    /// Whether an unknown person signing in is created: on until SCIM is configured for the
    /// tenant, off after.
    async fn auto_provision(&self, tenant: TenantId) -> Result<bool, DirectoryError>;

    /// A person by email, including one who is deactivated; not one who was deleted.
    async fn find_user(
        &self,
        tenant: TenantId,
        email: &str,
    ) -> Result<Option<DirUser>, DirectoryError>;
    async fn get_user(
        &self,
        tenant: TenantId,
        id: PersonId,
    ) -> Result<Option<DirUser>, DirectoryError>;
    /// Everyone who has not been deleted, in a stable order.
    async fn list_users(&self, tenant: TenantId) -> Result<Vec<DirUser>, DirectoryError>;
    /// Creates a person with the `member` role. If the email belonged to a person who was
    /// deleted, that person is brought back instead. `Conflict` if a live person has it.
    async fn create_user(&self, tenant: TenantId, new: NewUser) -> Result<DirUser, DirectoryError>;
    async fn update_user(
        &self,
        tenant: TenantId,
        id: PersonId,
        update: UserUpdate,
    ) -> Result<DirUser, DirectoryError>;
    /// Deletes in the provider's sense: inactive, hidden from listings, still in the graph.
    async fn delete_user(&self, tenant: TenantId, id: PersonId) -> Result<(), DirectoryError>;

    async fn list_groups(&self, tenant: TenantId) -> Result<Vec<DirGroup>, DirectoryError>;
    async fn get_group(
        &self,
        tenant: TenantId,
        id: &str,
    ) -> Result<Option<DirGroup>, DirectoryError>;
    /// Creates or replaces the group with this id.
    async fn put_group(&self, tenant: TenantId, group: DirGroup) -> Result<(), DirectoryError>;
    async fn delete_group(&self, tenant: TenantId, id: &str) -> Result<(), DirectoryError>;

    /// Makes the roles and teams the groups grant to `person` exactly `roles` and `teams`
    /// (by name; a team is created if it does not exist). Only what a group granted earlier
    /// may be taken away: roles and teams the person has by other means stay.
    async fn set_memberships(
        &self,
        tenant: TenantId,
        person: PersonId,
        roles: &BTreeSet<String>,
        teams: &BTreeSet<String>,
    ) -> Result<(), DirectoryError>;
}
