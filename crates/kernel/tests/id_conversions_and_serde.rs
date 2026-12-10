#![allow(clippy::unwrap_used)]

use std::str::FromStr;

use ko_kernel::*;
use uuid::Uuid;

#[test]
fn id_conversions_and_serde() {
    let u = Uuid::now_v7();
    let p = PersonId::from_uuid(u);
    assert_eq!(p.as_uuid(), u);
    let n: NodeId = p.into();
    assert_eq!(n.as_uuid(), u);
    let back: PersonId = n.into();
    assert_eq!(back, p);

    macro_rules! check {
        ($($t:ident),*) => {$(
            let id = $t::new();
            let n: NodeId = id.into();
            assert_eq!(n.as_uuid(), id.as_uuid());
            assert_eq!($t::from(n), id);
        )*};
    }
    check!(
        PersonId,
        TeamId,
        RoleId,
        GoalId,
        SourceId,
        DocumentId,
        InterviewId,
        QuestionId,
        AnswerId,
        ClaimId,
        ConflictId,
        PackId,
        ScopeId,
        SkillId
    );

    // Plain UUID string on the wire; Display and FromStr agree.
    assert_eq!(serde_json::to_string(&p).unwrap(), format!("\"{u}\""));
    assert_eq!(
        serde_json::from_str::<PersonId>(&format!("\"{u}\"")).unwrap(),
        p
    );
    assert_eq!(p.to_string(), u.to_string());
    assert_eq!(PersonId::from_str(&u.to_string()).unwrap(), p);
    assert!(PersonId::from_str("nope").is_err());
    let t = TenantId::new();
    assert_eq!(serde_json::to_string(&t).unwrap(), format!("\"{t}\""));

    // v7 ids are time-ordered and distinct.
    assert_eq!(NodeId::new().as_uuid().get_version_num(), 7);
    assert_ne!(NodeId::new(), NodeId::new());
    let _ = (EdgeId::new(), AgentId::new());
}
