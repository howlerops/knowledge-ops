#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use ko_kernel::{
    Label, LabelSet, Node, NodeId, PersonId, Props, ScopeId, ScopeKind, TeamId, TypeName,
};
use ko_policy::*;

fn label(s: &str) -> Label {
    Label::new(s).unwrap()
}
fn labels(v: &[&str]) -> LabelSet {
    LabelSet::from_labels(v.iter().map(|s| label(s)))
}
fn authz() -> Authorizer {
    Authorizer::new(PolicySet::default_policies())
}
fn admin() -> Principal {
    Principal::person(PersonId::new()).with_role("admin")
}

#[test]
fn system_allows_everything() {
    let r = Resource::of_type("Deal")
        .with_labels(labels(&["hr"]))
        .with_scope(ScopeKind::PersonPrivate(PersonId::new()));
    for a in Action::ALL {
        assert_eq!(
            authz().decide(&Principal::system(), *a, &r),
            Decision::Allow
        );
    }
}

#[test]
fn clearance_required_for_every_action() {
    let r = Resource::of_type("Deal").with_labels(labels(&["hr"]));
    for a in Action::ALL {
        assert_eq!(
            authz().decide(&admin(), *a, &r),
            Decision::Deny(DenyReason::MissingClearance(vec![label("hr")]))
        );
        assert!(
            authz()
                .decide(&admin().with_clearance(label("hr")), *a, &r)
                .is_allowed()
        );
    }
}

#[test]
fn clearance_lists_missing_labels() {
    let r = Resource::of_type("Deal").with_labels(labels(&["pii", "hr", "legal"]));
    let p = admin().with_clearance(label("legal"));
    assert_eq!(
        authz().decide(&p, Action::Read, &r),
        Decision::Deny(DenyReason::MissingClearance(vec![
            label("hr"),
            label("pii")
        ]))
    );
}

#[test]
fn private_scope_owner_only_even_for_admin() {
    let owner = PersonId::new();
    let r = Resource::of_type("Note").with_scope(ScopeKind::PersonPrivate(owner));
    let owner_p = Principal::person(owner).with_role("member");
    assert!(authz().decide(&owner_p, Action::Read, &r).is_allowed());
    assert!(authz().decide(&owner_p, Action::Write, &r).is_allowed());
    let boss = admin().with_report(owner);
    for a in Action::ALL {
        assert_eq!(
            authz().decide(&boss, *a, &r),
            Decision::Deny(DenyReason::PrivateScope)
        );
    }
}

#[test]
fn profile_scope_read_by_owner_and_manager_chain() {
    let owner = PersonId::new();
    let r = Resource::of_type("Person").with_scope(ScopeKind::PersonProfile(owner));
    let owner_p = Principal::person(owner).with_role("member");
    let manager = Principal::person(PersonId::new())
        .with_role("admin")
        .with_report(owner);
    let peer = admin();
    assert!(authz().decide(&owner_p, Action::Write, &r).is_allowed());
    assert!(authz().decide(&manager, Action::Read, &r).is_allowed());
    assert_eq!(
        authz().decide(&manager, Action::Write, &r),
        Decision::Deny(DenyReason::PrivateScope)
    );
    assert_eq!(
        authz().decide(&peer, Action::Read, &r),
        Decision::Deny(DenyReason::PrivateScope)
    );
}

#[test]
fn organisational_scopes_do_not_restrict() {
    let r = Resource::of_type("Doc")
        .with_scope(ScopeKind::Tenant)
        .with_scope(ScopeKind::Team(TeamId::new()))
        .with_scope(ScopeKind::Entity(NodeId::new()));
    assert!(authz().decide(&admin(), Action::Admin, &r).is_allowed());
}

fn node(scopes: &[ScopeId], ls: LabelSet) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Doc"),
        props: Props::new(),
        labels: ls,
        scopes: scopes.iter().copied().collect::<BTreeSet<_>>(),
    }
}

#[test]
fn unknown_scope_fails_closed() {
    let known = ScopeId::new();
    let unknown = ScopeId::new();
    let map = BTreeMap::from([(known, ScopeKind::Tenant)]);
    let n = node(&[known, unknown], LabelSet::empty());
    let err = authz()
        .authorize_node(&admin(), Action::Read, &map, n)
        .unwrap_err();
    assert!(matches!(err, PolicyError::Denied(DenyReason::UnknownScope)));
    let n = node(&[known], LabelSet::empty());
    assert!(
        authz()
            .authorize_node(&admin(), Action::Read, &map, n)
            .is_ok()
    );
}

#[test]
fn default_role_matrix() {
    use Action::*;
    let member = [Read, Write, ConductInterview, RunSkill];
    let lead = [
        Read,
        Write,
        ConductInterview,
        RunSkill,
        Merge,
        ApproveInterview,
        ResolveConflict,
        ManageSkill,
    ];
    let r = Resource::of_type("Doc");
    let table: [(&str, &[Action]); 3] =
        [("member", &member), ("lead", &lead), ("admin", Action::ALL)];
    for (role, allowed) in table {
        let p = Principal::person(PersonId::new()).with_role(role);
        for a in Action::ALL {
            assert_eq!(
                authz().decide(&p, *a, &r).is_allowed(),
                allowed.contains(a),
                "{role} {a:?}"
            );
        }
    }
}

#[test]
fn no_roles_denied() {
    let p = Principal::person(PersonId::new());
    let r = Resource::of_type("Doc");
    for a in Action::ALL {
        assert_eq!(
            authz().decide(&p, *a, &r),
            Decision::Deny(DenyReason::NoPolicyPermits)
        );
    }
    let unknown_role = Principal::person(PersonId::new()).with_role("wizard");
    assert!(!authz().decide(&unknown_role, Action::Read, &r).is_allowed());
}

#[test]
fn tenant_policy_forbid_by_type_and_role() {
    let src = format!(
        "{}\n{}",
        PolicySet::default_policies().source(),
        r#"forbid (principal, action == Action::"Read", resource)
           when { resource.ty == "Deal" && !principal.roles.contains("sales") };"#
    );
    let a = Authorizer::new(PolicySet::from_cedar(&src).unwrap());
    let deal = Resource::of_type("Deal");
    let doc = Resource::of_type("Doc");
    let plain = Principal::person(PersonId::new()).with_role("admin");
    let sales = Principal::person(PersonId::new())
        .with_role("member")
        .with_role("sales");
    assert!(!a.decide(&plain, Action::Read, &deal).is_allowed());
    assert!(a.decide(&plain, Action::Read, &doc).is_allowed());
    assert!(a.decide(&plain, Action::Write, &deal).is_allowed());
    assert!(a.decide(&sales, Action::Read, &deal).is_allowed());
    // A tenant permit for a custom role.
    let a2 = Authorizer::new(
        PolicySet::from_cedar(r#"permit (principal, action == Action::"Read", resource) when { principal.roles.contains("auditor") };"#)
            .unwrap(),
    );
    let auditor = Principal::person(PersonId::new()).with_role("auditor");
    assert!(a2.decide(&auditor, Action::Read, &doc).is_allowed());
    assert!(!a2.decide(&auditor, Action::Write, &doc).is_allowed());
}

#[test]
fn invalid_policy_rejected() {
    let err = PolicySet::from_cedar("permit (principal, action,").unwrap_err();
    assert!(matches!(err, PolicyError::InvalidPolicy(m) if !m.is_empty()));
}

#[test]
fn blanket_permit_cannot_bypass_hard_rules() {
    let a =
        Authorizer::new(PolicySet::from_cedar("permit (principal, action, resource);").unwrap());
    let owner = PersonId::new();
    let p = Principal::person(PersonId::new());
    assert!(
        a.decide(&p, Action::Admin, &Resource::of_type("Doc"))
            .is_allowed()
    );
    let labelled = Resource::of_type("Doc").with_labels(labels(&["hr"]));
    assert!(matches!(
        a.decide(&p, Action::Read, &labelled),
        Decision::Deny(DenyReason::MissingClearance(_))
    ));
    let private = Resource::of_type("Doc").with_scope(ScopeKind::PersonPrivate(owner));
    assert_eq!(
        a.decide(&p, Action::Read, &private),
        Decision::Deny(DenyReason::PrivateScope)
    );
    let map = BTreeMap::new();
    let n = node(&[ScopeId::new()], LabelSet::empty());
    assert!(a.authorize_node(&p, Action::Read, &map, n).is_err());
}

#[test]
fn filter_nodes_drops_unreadable() {
    let owner = PersonId::new();
    let private = ScopeId::new();
    let tenant = ScopeId::new();
    let map = BTreeMap::from([
        (private, ScopeKind::PersonPrivate(owner)),
        (tenant, ScopeKind::Tenant),
    ]);
    let ok = node(&[tenant], LabelSet::empty());
    let ok_id = ok.id;
    let nodes = vec![
        ok,
        node(&[private], LabelSet::empty()),
        node(&[tenant], labels(&["hr"])),
        node(&[ScopeId::new()], LabelSet::empty()),
    ];
    let out = authz().filter_nodes(&admin(), &map, nodes);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].id, ok_id);
    assert_eq!(out[0].action(), Action::Read);
}

#[test]
fn cleared_for_label_sets() {
    let a = authz();
    let p = Principal::person(PersonId::new())
        .with_clearance(label("hr"))
        .with_clearance(label("pii"));
    assert!(a.cleared_for(&p, &LabelSet::empty()));
    assert!(a.cleared_for(&p, &labels(&["hr"])));
    assert!(a.cleared_for(&p, &labels(&["hr", "pii"])));
    assert!(!a.cleared_for(&p, &labels(&["hr", "legal"])));
    assert!(a.cleared_for(&Principal::system(), &labels(&["legal"])));
}

#[test]
fn propagate_labels_union() {
    assert_eq!(propagate_labels([]), LabelSet::empty());
    let a = labels(&["a", "b"]);
    let b = labels(&["b", "c"]);
    assert_eq!(propagate_labels([&a, &b]), labels(&["a", "b", "c"]));
}

#[test]
fn authorized_try_map_keeps_proof() {
    let r = Resource::of_type("Doc");
    let v = authz()
        .authorize(&admin(), Action::Write, &r, 5u32)
        .unwrap();
    assert_eq!(*v, 5);
    let m = v.try_map(|n| Ok::<_, ()>(n.to_string())).unwrap();
    assert_eq!(m.action(), Action::Write);
    assert_eq!(m.into_inner(), "5");
    assert!(
        authz()
            .authorize(&Principal::person(PersonId::new()), Action::Read, &r, 1)
            .is_err()
    );
}

#[test]
fn default_policies_parse() {
    assert!(!PolicySet::default_policies().source().is_empty());
}

#[test]
fn people_scope_members_only_even_for_admin_and_manager() {
    let (a, b) = (PersonId::new(), PersonId::new());
    let r = Resource::of_type("Thread").with_scope(ScopeKind::People(BTreeSet::from([a, b])));
    for member in [a, b] {
        let p = Principal::person(member).with_role("member");
        for act in [Action::Read, Action::Write] {
            assert!(authz().decide(&p, act, &r).is_allowed());
        }
    }
    let boss = admin().with_report(a).with_report(b);
    let lead = Principal::person(PersonId::new())
        .with_role("lead")
        .with_report(a);
    for outsider in [boss, lead, Principal::person(PersonId::new())] {
        for act in Action::ALL {
            assert_eq!(
                authz().decide(&outsider, *act, &r),
                Decision::Deny(DenyReason::PrivateScope)
            );
        }
    }
    // Non-person principals (skills) are outside every set; system passes.
    let skill = Principal {
        person: None,
        roles: BTreeSet::new(),
        teams: BTreeSet::new(),
        clearances: LabelSet::empty(),
        reports: BTreeSet::new(),
        system: false,
    };
    assert!(!authz().decide(&skill, Action::Read, &r).is_allowed());
    assert!(
        authz()
            .decide(&Principal::system(), Action::Read, &r)
            .is_allowed()
    );
    // An empty set admits nobody but the system.
    let empty = Resource::of_type("Thread").with_scope(ScopeKind::People(BTreeSet::new()));
    assert!(!authz().decide(&admin(), Action::Read, &empty).is_allowed());
}

#[test]
fn people_scope_combined_with_labels() {
    let (a, b) = (PersonId::new(), PersonId::new());
    let owner = PersonId::new();
    let r = Resource::of_type("Turn")
        .with_labels(labels(&["confidential"]))
        .with_scope(ScopeKind::People(BTreeSet::from([a, b])))
        .with_scope(ScopeKind::PersonPrivate(owner));
    let cleared_member = Principal::person(a)
        .with_role("member")
        .with_clearance(label("confidential"));
    // Cleared and in the set, but not the private owner: all restrictive scopes must pass.
    assert_eq!(
        authz().decide(&cleared_member, Action::Read, &r),
        Decision::Deny(DenyReason::PrivateScope)
    );
    let r = Resource::of_type("Turn")
        .with_labels(labels(&["confidential"]))
        .with_scope(ScopeKind::People(BTreeSet::from([a, b])));
    assert!(
        authz()
            .decide(&cleared_member, Action::Read, &r)
            .is_allowed()
    );
    // In the set but not cleared: label denial.
    let uncleared = Principal::person(b).with_role("member");
    assert_eq!(
        authz().decide(&uncleared, Action::Read, &r),
        Decision::Deny(DenyReason::MissingClearance(vec![label("confidential")]))
    );
    // Cleared admin outside the set: scope denial.
    let boss = admin().with_clearance(label("confidential"));
    assert_eq!(
        authz().decide(&boss, Action::Read, &r),
        Decision::Deny(DenyReason::PrivateScope)
    );
}
