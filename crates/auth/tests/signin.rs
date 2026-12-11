#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use common::TestDirectory;
use ko_auth::{Directory, IdClaims, NewUser, Refusal, SignInError, UserUpdate, resolve_sign_in};

fn claims(email: &str) -> IdClaims {
    IdClaims {
        subject: "sub".into(),
        email: email.into(),
        name: Some("Lea Ng".into()),
    }
}

#[tokio::test]
async fn existing_person_signs_in_case_insensitively() {
    let dir = Arc::new(TestDirectory::default());
    let t = dir.add_tenant("corp.example", false);
    let lea = dir
        .create_user(
            t,
            NewUser {
                user_name: "lea@corp.example".into(),
                display_name: "Lea".into(),
                external_id: None,
                active: true,
            },
        )
        .await
        .unwrap();
    let s = resolve_sign_in(&*dir, &claims("LEA@Corp.Example"))
        .await
        .unwrap();
    assert_eq!((s.tenant, s.person), (t, lea.id));
}

#[tokio::test]
async fn unknown_domain_is_refused() {
    let dir = Arc::new(TestDirectory::default());
    dir.add_tenant("corp.example", true);
    let e = resolve_sign_in(&*dir, &claims("x@other.example"))
        .await
        .unwrap_err();
    assert!(matches!(e, SignInError::Refused(Refusal::NoWorkspace)));
    assert!(Refusal::NoWorkspace.message().contains("No workspace"));
}

#[tokio::test]
async fn unknown_person_is_created_as_member_when_auto_provisioning() {
    let dir = Arc::new(TestDirectory::default());
    let t = dir.add_tenant("corp.example", true);
    let s = resolve_sign_in(&*dir, &claims("new@corp.example"))
        .await
        .unwrap();
    assert_eq!(s.tenant, t);
    assert_eq!(dir.roles_of(t, s.person), ["member".to_owned()].into());
    let again = resolve_sign_in(&*dir, &claims("new@corp.example"))
        .await
        .unwrap();
    assert_eq!(again.person, s.person);
    let user = dir.get_user(t, s.person).await.unwrap().unwrap();
    assert_eq!(user.display_name, "Lea Ng");
}

#[tokio::test]
async fn unknown_person_is_refused_without_auto_provisioning() {
    let dir = Arc::new(TestDirectory::default());
    let t = dir.add_tenant("corp.example", false);
    let e = resolve_sign_in(&*dir, &claims("new@corp.example"))
        .await
        .unwrap_err();
    assert!(matches!(e, SignInError::Refused(Refusal::NotProvisioned)));
    assert!(dir.list_users(t).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_deactivated_person_is_refused_even_when_auto_provisioning() {
    let dir = Arc::new(TestDirectory::default());
    let t = dir.add_tenant("corp.example", true);
    let s = resolve_sign_in(&*dir, &claims("lea@corp.example"))
        .await
        .unwrap();
    dir.update_user(
        t,
        s.person,
        UserUpdate {
            active: Some(false),
            ..UserUpdate::default()
        },
    )
    .await
    .unwrap();
    let e = resolve_sign_in(&*dir, &claims("lea@corp.example"))
        .await
        .unwrap_err();
    assert!(matches!(e, SignInError::Refused(Refusal::Deactivated)));
}

#[tokio::test]
async fn the_person_comes_from_the_domains_tenant_only() {
    let dir = Arc::new(TestDirectory::default());
    let a = dir.add_tenant("a.example", true);
    let b = dir.add_tenant("b.example", true);
    let sa = resolve_sign_in(&*dir, &claims("x@a.example"))
        .await
        .unwrap();
    let sb = resolve_sign_in(&*dir, &claims("x@b.example"))
        .await
        .unwrap();
    assert_eq!((sa.tenant, sb.tenant), (a, b));
    assert_ne!(sa.person, sb.person);
}

/// Spec 0208: a member an administrator added signs in by exact email, whatever the domain, and
/// a workspace that registered a domain does not take them.
#[tokio::test]
async fn a_member_resolves_by_exact_email_without_the_domain_rule() {
    let dir = Arc::new(TestDirectory::default());
    let corp = dir.add_tenant("corp.example", false);
    let club = dir.add_tenant("club.example", false);
    let guest = dir
        .create_user(
            club,
            NewUser {
                user_name: "guest@mail.example".into(),
                display_name: "Guest".into(),
                external_id: None,
                active: true,
            },
        )
        .await
        .unwrap();
    let s = resolve_sign_in(&*dir, &claims("Guest@Mail.Example"))
        .await
        .unwrap();
    assert_eq!((s.tenant, s.person), (club, guest.id));
    assert_ne!(s.tenant, corp);
    // Another address on that domain is still nobody's.
    let e = resolve_sign_in(&*dir, &claims("other@mail.example"))
        .await
        .unwrap_err();
    assert!(matches!(e, SignInError::Refused(Refusal::NoWorkspace)));
    // Deactivated: refused, not sent on to the domain rule.
    dir.update_user(
        club,
        guest.id,
        UserUpdate {
            active: Some(false),
            ..UserUpdate::default()
        },
    )
    .await
    .unwrap();
    let e = resolve_sign_in(&*dir, &claims("guest@mail.example"))
        .await
        .unwrap_err();
    assert!(matches!(e, SignInError::Refused(Refusal::Deactivated)));
}
