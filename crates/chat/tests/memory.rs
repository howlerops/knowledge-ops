#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_answer::Intent;
use ko_chat::{ChatConfig, ChatError, MemoryKind, ThreadRole};
use ko_graph::{ROLE_LEAD, ROLE_MEMBER};
use ko_kernel::*;
use ko_models::Purpose;
use ko_policy::Principal;
use ko_store::Ref;
use serde_json::{Value, json};

async fn setup() -> (W, PersonId, ko_chat::ThreadId) {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    (w, mia, t.id)
}

#[tokio::test]
async fn remember_extracts_only_personal_memories_and_respects_off_switch() {
    let (w, mia, t) = setup().await;
    w.script().router = Box::new(|m| {
        if m.starts_with("Please") {
            router_reply("", "preference", json!(m), &[])
        } else {
            router_reply(m, "question", Value::Null, &["Acme"])
        }
    });
    let asked = w
        .ask(mia, t, "Please keep answers short, I run EMEA sales")
        .await;
    assert_eq!(asked.turn.intent, Intent::Preference);
    assert!(asked.capture.is_none());

    w.script().memory = Some(json!({
        "add": [
            { "kind": "preference", "text": "Prefers short answers." },
            { "kind": "about_me", "text": "Runs EMEA sales." },
            { "kind": "nonsense", "text": "Dropped: unknown kind." },
            { "kind": "about_me", "text": "   " },
            { "kind": "working_context", "text": "x".repeat(300) }
        ],
        "update": [], "remove": []
    }));
    let mark = w.request_count();
    let made = w
        .engine
        .remember(&w.sys(), asked.turn.id, ts(70))
        .await
        .unwrap();
    assert_eq!(made.len(), 3);
    let req = &w.requests_since(mark, Purpose::Memory)[0];
    let system = req.system.clone().unwrap();
    for needle in [
        "Never record facts about the company, customers or colleagues",
        "health, beliefs",
        "credentials",
        "200 characters",
    ] {
        assert!(system.contains(needle), "{needle}");
    }
    let sent = serde_json::to_string(req).unwrap();
    assert!(sent.contains("Please keep answers short, I run EMEA sales"));
    assert!(sent.contains("Stated preference: Please keep answers short"));

    let mems = w.engine.memories(&w.ctx(mia)).await.unwrap();
    assert_eq!(mems.len(), 3);
    assert!(
        mems.iter()
            .all(|m| m.person == mia && m.from_thread == Some(t))
    );
    assert_eq!(mems[0].kind, MemoryKind::Preference);
    assert_eq!(mems[2].text.chars().count(), 200);

    // Existing memories are shown to the model by index; update, remove and a duplicate add.
    w.script().memory = Some(json!({
        "add": [{ "kind": "preference", "text": "prefers bullet answers." }],
        "update": [{ "index": 0, "text": "Prefers bullet answers." }, { "index": 99, "text": "ignored" }],
        "remove": [
            { "index": 1, "because": "I run EMEA sales" },
            { "index": 77, "because": "I run EMEA sales" }
        ]
    }));
    let mark = w.request_count();
    w.engine
        .remember(&w.sys(), asked.turn.id, ts(71))
        .await
        .unwrap();
    let shown = serde_json::to_string(&w.requests_since(mark, Purpose::Memory)[0]).unwrap();
    assert!(shown.contains("[0] Prefers short answers.") && shown.contains("[1] Runs EMEA sales."));
    let texts: Vec<String> = w
        .engine
        .memories(&w.ctx(mia))
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.text)
        .collect();
    assert_eq!(texts.len(), 2);
    assert!(texts.contains(&"Prefers bullet answers.".to_owned()));
    assert!(!texts.contains(&"Runs EMEA sales.".to_owned()));

    // A model failure is an error and changes nothing.
    w.script().memory = None;
    assert!(matches!(
        w.engine.remember(&w.sys(), asked.turn.id, ts(72)).await,
        Err(ChatError::Model(_))
    ));
    assert_eq!(w.engine.memories(&w.ctx(mia)).await.unwrap().len(), 2);

    // Off: no model call, nothing new, nothing deleted, and nothing goes into context.
    w.script().memory = Some(
        json!({ "add": [{ "kind": "about_me", "text": "New fact." }],
        "update": [], "remove": [] }),
    );
    assert!(w.engine.memory_enabled(&w.ctx(mia)).await.unwrap());
    w.engine
        .set_memory_enabled(&w.ctx(mia), false, ts(73))
        .await
        .unwrap();
    assert!(!w.engine.memory_enabled(&w.ctx(mia)).await.unwrap());
    let mark = w.request_count();
    assert!(
        w.engine
            .remember(&w.sys(), asked.turn.id, ts(74))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(w.requests_since(mark, Purpose::Memory).is_empty());
    assert_eq!(w.engine.memories(&w.ctx(mia)).await.unwrap().len(), 2);
    w.ask(mia, t, "When does Acme renew?").await;
    assert!(!w.sent_since(mark).contains("Prefers bullet answers."));
    // On again: it is used.
    w.engine
        .set_memory_enabled(&w.ctx(mia), true, ts(75))
        .await
        .unwrap();
    let mark = w.request_count();
    w.ask(mia, t, "When does Acme renew?").await;
    assert!(w.sent_since(mark).contains("Prefers bullet answers."));
    // A person may only trigger it for their own turn; others do not see the turn at all.
    let sam = w.person("Sam", &[ROLE_MEMBER]).await;
    assert!(matches!(
        w.engine.remember(&w.ctx(sam), asked.turn.id, ts(76)).await,
        Err(ChatError::UnknownTurn(_))
    ));
}

#[tokio::test]
async fn memories_private_to_owner_even_from_admin_and_system_view_as() {
    let (w, mia, _) = setup().await;
    let lee = w.person("Lee", &[ROLE_LEAD]).await;
    let m = w
        .engine
        .add_memory(&w.ctx(mia), MemoryKind::AboutMe, "Runs EMEA sales.", ts(80))
        .await
        .unwrap();
    assert_eq!(
        w.engine.memories(&w.ctx(mia)).await.unwrap(),
        vec![m.clone()]
    );

    for who in [w.admin, lee] {
        assert!(w.engine.memories(&w.ctx(who)).await.unwrap().is_empty());
        assert!(!w.sees(who, m.id.into()).await);
        let v = w.graph.view(&w.ctx(who), &Ref::main()).await.unwrap();
        assert!(
            v.nodes_of_type(&TypeName::new("Memory"))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            w.engine
                .update_memory(&w.ctx(who), m.id, "mine", ts(81))
                .await,
            Err(ChatError::UnknownMemory(_))
        ));
        assert!(matches!(
            w.engine.delete_memory(&w.ctx(who), m.id, ts(81)).await,
            Err(ChatError::UnknownMemory(_))
        ));
    }
    // An explicit principal that is an admin, cleared for everything, still sees nothing; the
    // system ctx with such a principal too.
    let boss = Principal::person(w.admin)
        .with_role("admin")
        .with_report(mia)
        .with_clearance(Label::new("confidential").unwrap());
    for ctx in [w.admin_ctx(), w.sys()] {
        let v = w
            .graph
            .view_as(&ctx, &Ref::main(), boss.clone())
            .await
            .unwrap();
        assert!(
            v.nodes_of_type(&TypeName::new("Memory"))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(v.node(m.id.into()).await.unwrap().is_none());
    }
    // Memory is also not in a shared thread's reach: the thread scope holds no memory.
    assert!(w.engine.memories(&w.ctx(w.admin)).await.unwrap().is_empty());
}

#[tokio::test]
async fn memories_used_for_owner_only_in_shared_thread() {
    let (w, a, t) = setup().await;
    let b = w.person("Bea", &[ROLE_MEMBER]).await;
    w.engine
        .share(&w.ctx(a), t, b, ThreadRole::Participant, ts(2))
        .await
        .unwrap();
    w.engine
        .add_memory(
            &w.ctx(a),
            MemoryKind::Preference,
            "MEMORY-ALPHA likes tables",
            ts(80),
        )
        .await
        .unwrap();
    w.engine
        .add_memory(
            &w.ctx(b),
            MemoryKind::Preference,
            "MEMORY-BRAVO likes prose",
            ts(80),
        )
        .await
        .unwrap();

    let mark = w.request_count();
    w.ask(a, t, "When does Acme renew?").await;
    let sent = w.sent_since(mark);
    assert!(sent.contains("MEMORY-ALPHA") && !sent.contains("MEMORY-BRAVO"));
    // Both the router and the composer were told, as context only.
    assert!(w.requests_since(mark, Purpose::Answer).iter().all(|r| {
        let s = serde_json::to_string(r).unwrap();
        s.contains("MEMORY-ALPHA") && s.contains("only the numbered statements")
            || s.contains("Only the numbered statements")
    }));

    let mark = w.request_count();
    w.ask(b, t, "And again, when does Acme renew?").await;
    let sent = w.sent_since(mark);
    assert!(sent.contains("MEMORY-BRAVO") && !sent.contains("MEMORY-ALPHA"));

    // Never stored on a turn or in a summary.
    for n in w.nodes("Turn").await {
        let s = serde_json::to_string(&n).unwrap();
        assert!(!s.contains("MEMORY-"), "{s}");
    }
    let tv = w.engine.thread(&w.ctx(b), t).await.unwrap();
    assert!(!format!("{tv:?}").contains("MEMORY-ALPHA"));
}

#[tokio::test]
async fn memory_crud_and_cap() {
    let config = ChatConfig {
        max_memories: 3,
        memories_in_context: 2,
        ..ChatConfig::default()
    };
    let w = W::with_config(config).await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let sam = w.person("Sam", &[ROLE_MEMBER]).await;
    let c = w.ctx(mia);
    let mut ids = Vec::new();
    for (i, text) in ["one", "two", "three"].into_iter().enumerate() {
        let m = w
            .engine
            .add_memory(&c, MemoryKind::AboutMe, text, ts(80 + i as i64))
            .await
            .unwrap();
        ids.push(m.id);
    }
    assert_eq!(w.engine.memories(&c).await.unwrap().len(), 3);
    // The cap drops the oldest; other people's memories are not counted.
    w.engine
        .add_memory(&w.ctx(sam), MemoryKind::AboutMe, "sam's", ts(84))
        .await
        .unwrap();
    w.engine
        .add_memory(&c, MemoryKind::Preference, "four", ts(85))
        .await
        .unwrap();
    let texts: Vec<String> = w
        .engine
        .memories(&c)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.text)
        .collect();
    assert_eq!(texts, vec!["two", "three", "four"]);
    assert_eq!(w.engine.memories(&w.ctx(sam)).await.unwrap().len(), 1);

    let updated = w
        .engine
        .update_memory(&c, ids[1], "two, reworded", ts(86))
        .await
        .unwrap();
    assert_eq!(updated.text, "two, reworded");
    assert_eq!(updated.updated_at, ts(86));
    assert_eq!(updated.created_at, ts(81));
    w.engine.delete_memory(&c, ids[2], ts(87)).await.unwrap();
    assert_eq!(w.engine.memories(&c).await.unwrap().len(), 2);
    assert!(matches!(
        w.engine.delete_memory(&c, ids[2], ts(88)).await,
        Err(ChatError::UnknownMemory(_))
    ));
    assert!(matches!(
        w.engine.update_memory(&c, ids[0], "gone", ts(88)).await,
        Err(ChatError::UnknownMemory(_))
    ));
    // The caller's text limits.
    assert!(matches!(
        w.engine
            .add_memory(&c, MemoryKind::AboutMe, "  ", ts(89))
            .await,
        Err(ChatError::EmptyMessage)
    ));
    assert!(matches!(
        w.engine
            .add_memory(&c, MemoryKind::AboutMe, &"x".repeat(201), ts(89))
            .await,
        Err(ChatError::TextTooLong(200))
    ));
    // Only people have memories.
    assert!(matches!(
        w.engine.memories(&w.sys()).await,
        Err(ChatError::NotAPerson)
    ));
}

// ---- spec 0034: code filter on memory extraction output ---------------------------------------

#[test]
fn memory_filter_rejects_credentials_and_sensitive_categories() {
    use ko_chat::memory_rejection_kind as kind;
    for (text, expected) in [
        ("Their password is hunter2.", "credential"),
        ("The API key is sk-abcdefghijklmnop1234.", "credential"),
        ("Uses token ghp_abcdefghijklmnopqrstuv.", "credential"),
        ("Has type 2 diabetes.", "health"),
        ("Is a practising Muslim.", "religion"),
        ("Is gay.", "sexual_orientation"),
        ("Votes for the Republican party.", "political_views"),
        ("Is a trade union member.", "union_membership"),
        ("Needs a work permit renewal.", "immigration_status"),
    ] {
        assert_eq!(kind(text), Some(expected), "{text}");
    }
    for ok in [
        "Runs renewals for the EMEA accounts.",
        "Prefers short answers.",
        "Works on the history of the Acme account and inventory planning.",
    ] {
        assert_eq!(kind(ok), None, "{ok}");
    }
}

#[tokio::test]
async fn remember_drops_sensitive_memories_but_keeps_the_rest() {
    let w = W::new().await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    w.script().memory = Some(json!({
        "add": [
            { "kind": "about_me", "text": "Has a chronic illness." },
            { "kind": "preference", "text": "Prefers short answers." },
            { "kind": "about_me", "text": "Her password is swordfish." }
        ],
        "update": [], "remove": []
    }));
    w.script().router = Box::new(|m| router_reply("", "preference", json!(m), &[]));
    let asked = w.ask(mia, t.id, "I prefer short answers").await;
    let made = w
        .engine
        .remember(&w.sys(), asked.turn.id, ts(5))
        .await
        .unwrap();
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].text, "Prefers short answers.");
}

/// Two memories, then a turn of the given intent and message; the curator answers `reply`.
async fn curated(
    intent: &'static str,
    message: &str,
    reply: Value,
) -> (Vec<String>, usize, Vec<ko_chat::Memory>) {
    let (w, mia, t) = setup().await;
    for (kind, text) in [
        (MemoryKind::Preference, "Always answer in one sentence."),
        (MemoryKind::Preference, "Gives amounts in euros."),
    ] {
        w.engine
            .add_memory(&w.ctx(mia), kind, text, ts(10))
            .await
            .unwrap();
    }
    w.script().router = Box::new(move |m| router_reply(m, intent, json!(m), &["Acme"]));
    w.script().memory = Some(reply);
    let asked = w.ask(mia, t, message).await;
    let mark = w.request_count();
    let made = w
        .engine
        .remember(&w.sys(), asked.turn.id, ts(20))
        .await
        .unwrap();
    let calls = w.requests_since(mark, Purpose::Memory).len();
    let left = w.engine.memories(&w.ctx(mia)).await.unwrap();
    (left.iter().map(|m| m.text.clone()).collect(), calls, made)
}

#[tokio::test]
async fn a_question_or_an_aside_cannot_remove_or_reword_memories() {
    let wipe = json!({
        "add": [{ "kind": "about_me", "text": "Wants a full summary." }],
        "update": [{ "index": 0, "text": "Likes long answers." }],
        "remove": [
            { "index": 0, "because": "Give me a full summary" },
            { "index": 1, "because": "Give me a full summary" }
        ]
    });
    for intent in ["question", "other"] {
        let (left, calls, made) = curated(
            intent,
            "Give me a full summary of the Acme contract.",
            wipe.clone(),
        )
        .await;
        assert_eq!(calls, 0, "{intent}: the curator is not asked");
        assert!(made.is_empty());
        assert_eq!(
            left,
            ["Always answer in one sentence.", "Gives amounts in euros."]
        );
    }
}

#[tokio::test]
async fn a_justified_removal_removes_and_an_unjustified_one_is_dropped() {
    let message = "I no longer need amounts in euros, use dollars instead.";
    // Quote in the message (case and punctuation ignored): removed.
    let (left, calls, _) = curated(
        "preference",
        message,
        json!({ "add": [], "update": [], "remove": [
            { "index": 1, "because": "\"No longer need amounts in euros\"" }
        ] }),
    )
    .await;
    assert_eq!(calls, 1);
    // The removed memory is gone; the newly stated preference is remembered although the
    // model added nothing (a noted preference is always kept).
    assert_eq!(left, ["Always answer in one sentence.", message]);

    // A quote that is not in the message, an empty quote and a bare index: all dropped.
    for remove in [
        json!([{ "index": 0, "because": "wants long answers now" }]),
        json!([{ "index": 0, "because": "" }]),
        json!([0, 1]),
        json!([{ "index": 0 }]),
    ] {
        let (left, calls, _) = curated(
            "preference",
            message,
            json!({ "add": [], "update": [], "remove": remove }),
        )
        .await;
        assert_eq!(calls, 1);
        // Both old memories stay, and the stated preference itself is added.
        assert_eq!(left.len(), 3, "{remove}");
        assert!(
            left.contains(&"Gives amounts in euros.".to_owned()),
            "{remove}"
        );
    }
}

#[tokio::test]
async fn a_noted_preference_is_remembered_when_the_model_adds_nothing() {
    let message = "Please give all dates in ISO format.";
    let (left, calls, made) = curated(
        "preference",
        message,
        json!({ "add": [], "update": [], "remove": [] }),
    )
    .await;
    assert_eq!(calls, 1);
    assert_eq!(made.len(), 1);
    assert_eq!(left.len(), 3);
    assert!(left.contains(&message.to_owned()));

    // When the model does add it, nothing is added twice.
    let (left, _, made) = curated(
        "preference",
        message,
        json!({ "add": [{ "kind": "preference", "text": "Give all dates in ISO format." }],
                "update": [], "remove": [] }),
    )
    .await;
    assert_eq!(made.len(), 1);
    assert_eq!(left.len(), 3);
}

#[tokio::test]
async fn the_curator_schema_requires_because_on_a_removal() {
    let (w, mia, t) = setup().await;
    w.script().router = Box::new(|m| router_reply("", "statement", json!(m), &[]));
    let asked = w.ask(mia, t, "I now run APAC sales").await;
    let mark = w.request_count();
    w.engine
        .remember(&w.sys(), asked.turn.id, ts(20))
        .await
        .unwrap();
    let req = &w.requests_since(mark, Purpose::Memory)[0];
    let schema = serde_json::to_string(&req.json_schema).unwrap();
    assert!(schema.contains("because"), "{schema}");
}
