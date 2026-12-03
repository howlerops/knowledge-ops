#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0072: erasing a person also blanks the capture proposals, feedback comments, skill
//! runs, resolution notes and interview text that they wrote or that quotes them, and the
//! purge removes it from every stored version.

mod common;

use std::collections::BTreeSet;

use axum::http::StatusCode;
use chrono::Utc;
use common::*;
use ko_chat::{CaptureProposal, Feedback, ProposalId, ProposalKind, ProposalStatus, Rating};
use ko_kernel::{
    CommitId, Interview, InterviewId, InterviewMode, InterviewStatus, LabelSet, Node, NodeId,
    PersonId, Record, SkillId, SourceId, TypeName,
};
use ko_skills::{ActionOutcome, ActionRecord, SkillRun};
use ko_store::Ref;
use serde_json::{Value, json};

/// Words the erased person wrote (or that quote them). None may be readable after the purge.
const ERASED: &[&str] = &[
    "ZQX-PROPOSAL-1",
    "ZQX-COMMENT-2",
    "ZQX-RUN-OUT-3",
    "ZQX-RUN-ARG-4",
    "ZQX-RUN-ERR-5",
    "ZQX-NOTE-6",
    "ZQX-INTERVIEWER-7",
];
const KEPT: &[&str] = &[
    "KEPT-PROPOSAL-1",
    "KEPT-COMMENT-2",
    "KEPT-RUN-OUT-3",
    "KEPT-NOTE-6",
    "KEPT-INTERVIEWER-7",
];

fn world() -> World {
    World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    })
}

struct Scene {
    w: World,
    f: Fixture,
    ann: PersonId,
    ben: PersonId,
    interviews: Vec<InterviewId>,
}

/// Seeds one person's proposal, feedback, skill run and interview with `tag`ged words.
async fn seed(w: &World, f: &Fixture, who: PersonId, tag: &str) -> InterviewId {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let mut tx = rt
        .graph
        .tx(&sys, &ko_kernel::BranchName::main())
        .await
        .unwrap();
    tx.put(Record::new(CaptureProposal {
        id: ProposalId::new(),
        thread: ko_chat::ThreadId::new(),
        turn: ko_chat::TurnId::new(),
        person: who,
        text: format!("{tag}-PROPOSAL-1 Acme renews in March"),
        kind: ProposalKind::Statement,
        status: ProposalStatus::Offered,
    }))
    .unwrap();
    tx.put(Record::new(Feedback {
        id: NodeId::new(),
        thread: ko_chat::ThreadId::new(),
        turn: ko_chat::TurnId::new(),
        person: who,
        rating: Rating::NotHelpful,
        comment: Some(format!("{tag}-COMMENT-2 wrong")),
        at: Utc::now(),
    }))
    .unwrap();
    let run = SkillRun {
        skill: SkillId::new(),
        audience: who,
        output: format!("{tag}-RUN-OUT-3 digest"),
        tools_used: vec!["list_conflicts".to_owned()],
        actions: vec![ActionRecord {
            name: "slack.post".to_owned(),
            args: json!({ "text": format!("{tag}-RUN-ARG-4") }),
            outcome: ActionOutcome::Failed(format!("{tag}-RUN-ERR-5 refused")),
        }],
        delivered: vec![ko_kernel::Delivery::App],
        at: Utc::now(),
    };
    let Ok(Value::Object(props)) = serde_json::to_value(&run) else {
        panic!("run is an object")
    };
    tx.put_node(Node {
        id: NodeId::new(),
        ty: TypeName::new("SkillRun"),
        props: props.into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: BTreeSet::new(),
    })
    .unwrap();
    let id = InterviewId::new();
    let mut node = Record::new(Interview {
        id,
        interviewee: who,
        mode: InterviewMode::Text,
        status: InterviewStatus::Completed,
        topic: "renewals".to_owned(),
        language: "en".to_owned(),
        created_at: Utc::now(),
        consent_at: None,
    })
    .to_node()
    .unwrap();
    node.props.insert(
        "transcript".to_owned(),
        json!([
            { "speaker": "interviewer", "text": format!("{tag}-INTERVIEWER-7 you said March?") },
            { "speaker": "interviewee", "source": SourceId::new().to_string() },
            { "speaker": "interviewer", "text": format!("{tag}-INTERVIEWER-7 thanks") },
        ]),
    );
    tx.put_node(node).unwrap();
    tx.commit_at(ko_kernel::Cause::Human, "seed", Vec::new(), Utc::now())
        .await
        .unwrap();
    id
}

/// Ann and Ben (both admins, so each can resolve conflicts) with the same kinds of records,
/// and one resolved conflict each.
async fn scene(w: World, slug: &str) -> Scene {
    let f = w.tenant(slug).await;
    let (ann, ann_t) = w.member(&f, "Ann", None, &["admin"]).await;
    let (ben, ben_t) = w.member(&f, "Ben", None, &["admin"]).await;
    let mut interviews = vec![seed(&w, &f, ann, "ZQX").await];
    interviews.push(seed(&w, &f, ben, "KEPT").await);
    for (pred, a, b, token, tag) in [
        ("terms", "net30", "net60", &ann_t, "ZQX"),
        ("region", "emea", "apac", &ben_t, "KEPT"),
    ] {
        let (sa, sb) = (
            format!("Acme {pred} is {a}."),
            format!("Acme {pred} is {b}."),
        );
        w.tenant_claim(&f, f.admin, &sa, claim(pred, a, &sa)).await;
        w.tenant_claim(&f, f.admin, &sb, claim(pred, b, &sb)).await;
        let list = w.get("/v1/conflicts", &f.admin_token).await.json();
        let c = list["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["claims"].to_string().contains(&sa))
            .unwrap()
            .clone();
        let winner = c["claims"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["statement"] == json!(sa))
            .unwrap()["id"]
            .clone();
        let r = w
            .post(
                &format!("/v1/conflicts/{}/resolve", c["id"].as_str().unwrap()),
                token,
                json!({ "winner": winner, "note": format!("{tag}-NOTE-6 contract says so") }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    Scene {
        w,
        f,
        ann,
        ben,
        interviews,
    }
}

/// Everything the store can return for the tenant, as one string: every commit reachable from
/// any branch, every version of every node changed in any commit as read at every commit, the
/// pairwise diffs, and text search at every commit.
async fn everything(w: &World, f: &Fixture) -> String {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys).unwrap();
    let mut seen: BTreeSet<CommitId> = BTreeSet::new();
    let mut stack: Vec<CommitId> = store
        .branches(&sys)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.head)
        .collect();
    let mut commits = Vec::new();
    while let Some(id) = stack.pop() {
        if seen.insert(id.clone()) {
            let c = store.get_commit(&sys, &id).await.unwrap();
            stack.extend(c.parents.iter().cloned());
            commits.push(c);
        }
    }
    let ids: BTreeSet<NodeId> = commits
        .iter()
        .flat_map(|c| c.changed_nodes.iter().copied())
        .collect();
    let mut out = String::new();
    for c in &commits {
        out.push_str(&format!("{c:?}\n"));
        let at = Ref::Commit(c.id.clone());
        for id in &ids {
            out.push_str(&format!(
                "{:?}\n",
                store.get_node(&sys, &at, *id).await.unwrap()
            ));
        }
        for q in ["ZQX", "KEPT", "Acme", "pays"] {
            out.push_str(&format!(
                "{:?}\n",
                store.search_text(&sys, &at, q, None, 100).await.unwrap()
            ));
        }
        for d in &commits {
            let to = Ref::Commit(d.id.clone());
            out.push_str(&format!(
                "{:?}\n",
                store.diff(&sys, &at, &to).await.unwrap()
            ));
        }
    }
    out
}

fn leaks(text: &str) -> Vec<&'static str> {
    ERASED
        .iter()
        .copied()
        .filter(|m| text.contains(m))
        .collect()
}

fn missing(text: &str) -> Vec<&'static str> {
    KEPT.iter().copied().filter(|m| !text.contains(m)).collect()
}

async fn erase(s: &Scene, who: PersonId) -> Value {
    let r =
        s.w.post(
            &format!("/v1/people/{who}/erase"),
            &s.f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

async fn nodes_of(w: &World, f: &Fixture, ty: &str) -> Vec<Node> {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let view = rt.graph.view(&rt.system_ctx(), &Ref::main()).await.unwrap();
    view.nodes_of_type(&TypeName::new(ty))
        .await
        .unwrap()
        .into_iter()
        .map(|n| (*n).clone())
        .collect()
}

#[tokio::test]
async fn erasing_a_person_blanks_their_capture_proposals_feedback_and_skill_runs() {
    let s = scene(world(), "acme").await;
    let body = erase(&s, s.ann).await;
    assert_eq!(body["capture_proposals"], 1, "{body}");
    assert_eq!(body["feedback"], 1, "{body}");
    assert_eq!(body["skill_runs"], 1, "{body}");

    let mine = |n: &Node, key: &str| {
        n.props
            .get(key)
            .and_then(|v| serde_json::from_value::<PersonId>(v.clone()).ok())
            == Some(s.ann)
    };
    let proposals = nodes_of(&s.w, &s.f, "CaptureProposal").await;
    assert_eq!(proposals.len(), 2, "ids stay");
    for n in &proposals {
        if mine(n, "person") {
            assert_eq!(n.props["text"], "[erased]");
            assert_eq!(n.props["status"], json!("offered"), "state stays");
        } else {
            assert!(n.props["text"].as_str().unwrap().starts_with("KEPT-"));
        }
    }
    for n in nodes_of(&s.w, &s.f, "Feedback").await {
        if mine(&n, "person") {
            assert_eq!(n.props["comment"], "[erased]");
            assert_eq!(n.props["rating"], json!("not_helpful"), "rating stays");
        } else {
            assert!(n.props["comment"].as_str().unwrap().starts_with("KEPT-"));
        }
    }
    let runs = nodes_of(&s.w, &s.f, "SkillRun").await;
    assert_eq!(runs.len(), 2);
    for n in &runs {
        let run: SkillRun = serde_json::from_value(json!(n.props)).unwrap();
        if run.audience == s.ann {
            assert_eq!(run.output, "[erased]");
            assert_eq!(run.actions[0].args, json!("[erased]"));
            assert_eq!(
                run.actions[0].outcome,
                ActionOutcome::Failed("[erased]".to_owned())
            );
            assert_eq!(run.actions[0].name, "slack.post", "names stay");
        } else {
            assert!(run.output.starts_with("KEPT-"));
        }
    }
    // A second erasure blanks nothing more.
    let again = erase(&s, s.ann).await;
    assert_eq!(again["capture_proposals"], 0, "{again}");
    assert_eq!(again["feedback"], 0);
    assert_eq!(again["skill_runs"], 0);
    assert_eq!(again["resolution_notes"], 0);
    assert_eq!(again["interview_turns"], 0);
}

#[tokio::test]
async fn erasing_a_person_blanks_the_notes_they_typed_and_keeps_the_resolution() {
    let s = scene(world(), "acme").await;
    let body = erase(&s, s.ann).await;
    assert_eq!(body["resolution_notes"], 1, "{body}");
    let mut seen = 0;
    for n in nodes_of(&s.w, &s.f, "Conflict").await {
        let r = &n.props["resolution"];
        assert_eq!(n.props["status"], json!("resolved"), "status stays");
        assert!(r["winner"].is_string(), "the winner stays: {r}");
        if r["resolved_by"] == json!(s.ann) {
            assert_eq!(r["note"], "[erased]");
            seen += 1;
        } else {
            assert_eq!(r["resolved_by"], json!(s.ben));
            assert!(r["note"].as_str().unwrap().starts_with("KEPT-NOTE-6"));
        }
    }
    assert_eq!(seen, 1);
}

#[tokio::test]
async fn erasing_a_person_blanks_their_interview_turns_on_both_sides() {
    let s = scene(world(), "acme").await;
    let body = erase(&s, s.ann).await;
    assert_eq!(body["interview_turns"], 2, "{body}");
    for n in nodes_of(&s.w, &s.f, "Interview").await {
        let turns = n.props["transcript"].as_array().unwrap();
        assert_eq!(turns.len(), 3, "turns stay");
        let ann = n.props["interviewee"] == json!(s.ann);
        for t in turns {
            match t["speaker"].as_str().unwrap() {
                "interviewer" if ann => assert_eq!(t["text"], "[erased]"),
                "interviewer" => assert!(t["text"].as_str().unwrap().starts_with("KEPT-")),
                _ => assert!(
                    t["source"].is_string(),
                    "the interviewee side is a source id"
                ),
            }
        }
        assert_eq!(n.props["status"], json!("completed"));
    }
    assert_eq!(s.interviews.len(), 2);
}

#[tokio::test]
async fn the_purge_leaves_none_of_it_in_any_version_diff_or_search() {
    let s = scene(world(), "acme").await;
    let before = everything(&s.w, &s.f).await;
    assert_eq!(
        leaks(&before).len(),
        ERASED.len(),
        "the scene wrote them all"
    );
    let body = erase(&s, s.ann).await;
    assert_eq!(body["purge"]["state"], "done", "{body}");
    let after = everything(&s.w, &s.f).await;
    assert_eq!(leaks(&after), Vec::<&str>::new());
    assert_eq!(missing(&after), Vec::<&str>::new(), "Ben's stay");
}

#[tokio::test]
async fn another_persons_and_another_tenants_records_are_untouched() {
    let s = scene(world(), "acme").await;
    let f2 = s.w.tenant("rival").await;
    let (bo, _) = s.w.member(&f2, "Bo", None, &["admin"]).await;
    seed(&s.w, &f2, bo, "ZQX").await;
    let rival_before = everything(&s.w, &f2).await;

    let body = erase(&s, s.ann).await;
    assert_eq!(body["capture_proposals"], 1, "{body}");
    // Ben has his own; erasing Ann counted none of his, and erasing him counts his alone.
    let ben = erase(&s, s.ben).await;
    assert_eq!(ben["capture_proposals"], 1, "{ben}");
    assert_eq!(ben["skill_runs"], 1);
    assert_eq!(ben["interview_turns"], 2);

    // The other tenant still has every word, in every version.
    let rival_after = everything(&s.w, &f2).await;
    assert_eq!(
        leaks(&rival_after).len(),
        ERASED.len() - 1,
        "all but the note"
    );
    assert_eq!(
        rival_before.contains("ZQX-RUN-OUT-3"),
        rival_after.contains("ZQX-RUN-OUT-3")
    );
    // Acme's admin cannot erase the other tenant's person.
    let r =
        s.w.post(
            &format!("/v1/people/{bo}/erase"),
            &s.f.admin_token,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    for n in nodes_of(&s.w, &f2, "CaptureProposal").await {
        assert!(n.props["text"].as_str().unwrap().starts_with("ZQX-"));
    }
}
