//! Sign-in resolution: a verified email becomes a tenant (by domain) and a person (by email
//! in that tenant). Refusals are fixed text a person can read.

use ko_kernel::{PersonId, TenantId};

use crate::directory::{Directory, DirectoryError, NewUser, normalize_email};
use crate::oidc::IdClaims;

/// Why a sign-in is refused although the identity provider vouched for the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No workspace has registered the email's domain.
    NoWorkspace,
    /// The workspace is managed by SCIM and the person has not been added.
    NotProvisioned,
    /// The person was deactivated by their administrator.
    Deactivated,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::NoWorkspace => "no_workspace",
            Self::NotProvisioned => "not_provisioned",
            Self::Deactivated => "deactivated",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::NoWorkspace => {
                "No workspace uses this email domain. Ask your administrator to set one up."
            }
            Self::NotProvisioned => {
                "Your administrator has not added you to this workspace yet. Ask them to add you."
            }
            Self::Deactivated => "Your account in this workspace has been deactivated.",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SignInError {
    #[error("sign-in refused: {}", .0.code())]
    Refused(Refusal),
    #[error(transparent)]
    Directory(#[from] DirectoryError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedIn {
    pub tenant: TenantId,
    pub person: PersonId,
}

/// Email -> tenant -> person. An unknown person is created with the `member` role when the
/// tenant auto-provisions, otherwise refused. A deactivated person is always refused.
pub async fn resolve_sign_in(
    directory: &dyn Directory,
    claims: &IdClaims,
) -> Result<SignedIn, SignInError> {
    let email = normalize_email(&claims.email);
    // A member an administrator added is theirs by exact email, whatever the domain (spec 0208).
    if let Some((tenant, user)) = directory.member_by_email(&email).await? {
        return if user.active {
            Ok(SignedIn {
                tenant,
                person: user.id,
            })
        } else {
            Err(SignInError::Refused(Refusal::Deactivated))
        };
    }
    let tenant = directory
        .tenant_for_email(&email)
        .await?
        .ok_or(SignInError::Refused(Refusal::NoWorkspace))?;
    match directory.find_user(tenant, &email).await? {
        Some(user) if user.active => Ok(SignedIn {
            tenant,
            person: user.id,
        }),
        Some(_) => Err(SignInError::Refused(Refusal::Deactivated)),
        None => {
            if !directory.auto_provision(tenant).await? {
                return Err(SignInError::Refused(Refusal::NotProvisioned));
            }
            let display_name = claims
                .name
                .clone()
                .unwrap_or_else(|| email.split('@').next().unwrap_or(&email).to_owned());
            let created = directory
                .create_user(
                    tenant,
                    NewUser {
                        user_name: email,
                        display_name,
                        external_id: None,
                        active: true,
                    },
                )
                .await;
            // Two first sign-ins at once: the loser finds the winner's person.
            let user = match created {
                Ok(u) => u,
                Err(DirectoryError::Conflict) => directory
                    .find_user(tenant, &normalize_email(&claims.email))
                    .await?
                    .ok_or(DirectoryError::NotFound)?,
                Err(e) => return Err(e.into()),
            };
            if !user.active {
                return Err(SignInError::Refused(Refusal::Deactivated));
            }
            Ok(SignedIn {
                tenant,
                person: user.id,
            })
        }
    }
}
