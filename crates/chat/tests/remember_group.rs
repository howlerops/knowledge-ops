#![allow(clippy::unwrap_used)]
//! Spec 0162: `remember_group` writes the memories the one-turn-at-a-time `remember` writes for
//! the same turns in the same order.

mod common;

use std::collections::BTreeMap;

use common::*;
use ko_chat::{ChatConfig, ChatError, MemoryKind, TurnId};
use ko_graph::ROLE_MEMBER;
use ko_kernel::*;
use ko_models::Purpose;
use ko_store::Ref;
use serde_json::{Value, json};

/// A curator that follows the message: "My role is X" adds a role, "I like X" a preference,
/// "Correction: role is X" rewords the role it was shown, "Forget likes X" removes the
/// preference it was shown, "BOOM" fails. Anything else changes nothing.
fn curator(prompt: &str) -> Option<Value> {
    let message = prompt.lines().next()?.strip_prefix("Message: ")?;
    let shown: Vec<(usize, String)> = prompt
        .lines()
        .filter_map(|l| {
            let (i, t) = l.strip_prefix('[')?.split_once("] ")?;
            Some((i.parse().ok()?, t.to_owned()))
        })
        .collect();
    let find = |starts: &str| {
        shown
            .iter()
            .find(|(_, t)| t.starts_with(starts))
            .map(|(i, _)| *i)
    };
    let none = json!({ "add": [], "update": [], "remove": [] });
    if message == "BOOM" {
        return None;
    }
    Some(if let Some(r) = message.strip_prefix("My role is ") {
        json!({ "add": [{ "kind": "about_me", "text": format!("Role is {r}.") }],
                "update": [], "remove": [] })
    } else if let Some(x) = message.strip_prefix("I like ") {
        json!({ "add": [{ "kind": "preference", "text": format!("Likes {x}.") }],
                "update": [], "remove": [] })
    } else if let Some(r) = message.strip_prefix("Correction: role is ") {
        match find("Role is") {
            Some(i) => json!({ "add": [], "remove": [],
                "update": [{ "index": i, "text": format!("Role is {r}.") }] }),
            None => json!({ "add": [{ "kind": "about_me", "text": format!("Role is {r}.") }],
                "update": [], "remove": [] }),
        }
    } else if let Some(x) = message.strip_prefix("Forget likes ") {
        match find(&format!("Likes {x}")) {
            // The update names no memory: a preference turn whose reply changes nothing else
            // would have its noted preference added.
            Some(i) => json!({ "add": [], "update": [{ "index": 99, "text": "none" }],
                "remove": [{ "index": i, "because": message }] }),
            None => none,
        }
    } else {
        none
    })
}

struct World {
    w: W,
    people: BTreeMap<&'static str, PersonId>,
    /// (who, message, turn), in queue order.
    turns: Vec<(&'static str, &'static str, TurnId)>,
}

/// The same people, the same stored turns (in the same order), memory seeded for one of them.
async fn world(config: ChatConfig, script: &[(&'static str, &'static str)]) -> World {
    let w = W::with_config(config).await;
    {
        let mut s = w.script();
        s.router = Box::new(|m| {
            let intent = if m.starts_with("Q:") {
                "question"
            } else {
                "preference"
            };
            router_reply(m, intent, Value::Null, &[])
        });
        s.memory_fn = Some(Box::new(curator));
    }
    let mut people = BTreeMap::new();
    let mut threads = BTreeMap::new();
    for name in ["mia", "sam", "lee", "pat"] {
        let p = w.person(name, &[ROLE_MEMBER]).await;
        threads.insert(name, w.thread(p).await.id);
        people.insert(name, p);
    }
    w.engine
        .add_memory(
            &w.ctx(people["lee"]),
            MemoryKind::AboutMe,
            "Role is intern.",
            ts(50),
        )
        .await
        .unwrap();
    w.engine
        .set_memory_enabled(&w.ctx(people["pat"]), false, ts(51))
        .await
        .unwrap();
    let mut turns = Vec::new();
    for (k, (who, message)) in script.iter().enumerate() {
        let asked = w
            .ask_at(people[who], threads[who], message, 60 + k as i64)
            .await
            .unwrap()
            .0;
        turns.push((*who, *message, asked.turn.id));
    }
    World { w, people, turns }
}

const SCRIPT: &[(&str, &str)] = &[
    ("mia", "My role is analyst"),
    ("sam", "I like tea"),
    ("mia", "I like green"),
    ("lee", "Correction: role is manager"),
    ("mia", "Correction: role is lead"),
    ("sam", "Forget likes tea"),
    ("lee", "Q: what is the date"),
    ("pat", "I like jazz"),
    ("sam", "I like coffee"),
];

fn at(k: usize) -> chrono::DateTime<chrono::Utc> {
    ts(100 + k as i64)
}

/// What the world holds: per person, their memories in read order, without ids.
async fn memories(wd: &World) -> BTreeMap<&'static str, Vec<(MemoryKind, String, String, String)>> {
    let mut out = BTreeMap::new();
    for (name, p) in &wd.people {
        let mems = wd.w.engine.memories(&wd.w.ctx(*p)).await.unwrap();
        out.insert(
            *name,
            mems.into_iter()
                .map(|m| {
                    (
                        m.kind,
                        m.text,
                        m.created_at.to_rfc3339(),
                        m.updated_at.to_rfc3339(),
                    )
                })
                .collect(),
        );
    }
    out
}

/// What each Memory request was shown, by the message of the turn.
fn shown(wd: &World) -> BTreeMap<String, String> {
    wd.w.chat
        .requests()
        .into_iter()
        .filter(|r| r.purpose == Purpose::Memory)
        .map(|r| {
            let text = r.messages[0].content.clone();
            let message = text
                .lines()
                .next()
                .unwrap()
                .trim_start_matches("Message: ")
                .to_owned();
            (message, text)
        })
        .collect()
}

async fn remember_commits(wd: &World) -> usize {
    let store = wd.w.graph.system_store(&wd.w.sys()).unwrap();
    store
        .log(&wd.w.sys(), &Ref::main(), 1000)
        .await
        .unwrap()
        .iter()
        .filter(|c| c.meta.message == "remember")
        .count()
}

async fn one_by_one(config: ChatConfig, script: &[(&'static str, &'static str)]) -> World {
    let wd = world(config, script).await;
    for (k, (_, _, turn)) in wd.turns.iter().enumerate() {
        wd.w.engine
            .remember(&wd.w.sys(), *turn, at(k))
            .await
            .unwrap();
    }
    wd
}

async fn together(config: ChatConfig, script: &[(&'static str, &'static str)]) -> World {
    let wd = world(config, script).await;
    let group: Vec<(TurnId, chrono::DateTime<chrono::Utc>)> = wd
        .turns
        .iter()
        .enumerate()
        .map(|(k, (_, _, t))| (*t, at(k)))
        .collect();
    let done = wd.w.engine.remember_group(&wd.w.sys(), &group).await;
    assert_eq!(done.len(), group.len());
    for r in &done {
        assert!(r.is_ok(), "{:?}", r.as_ref().err());
    }
    wd
}

#[tokio::test]
async fn a_group_writes_what_one_turn_at_a_time_writes() {
    let a = one_by_one(ChatConfig::default(), SCRIPT).await;
    let b = together(ChatConfig::default(), SCRIPT).await;
    let (ma, mb) = (memories(&a).await, memories(&b).await);
    assert_eq!(ma, mb);
    // The expected memories, so equal-but-empty cannot pass.
    let texts = |m: &BTreeMap<&str, Vec<(MemoryKind, String, String, String)>>, who: &str| {
        m[who].iter().map(|x| x.1.clone()).collect::<Vec<_>>()
    };
    assert_eq!(texts(&mb, "mia"), ["Role is lead.", "Likes green."]);
    assert_eq!(texts(&mb, "sam"), ["Likes coffee."]);
    assert_eq!(texts(&mb, "lee"), ["Role is manager."]);
    assert!(texts(&mb, "pat").is_empty(), "memory off for pat");

    // Each turn was shown the memories the earlier turns of that person left.
    let (sa, sb) = (shown(&a), shown(&b));
    assert_eq!(sa, sb);
    assert!(sb["Correction: role is lead"].contains("[0] Role is analyst."));
    assert!(sb["Correction: role is lead"].contains("[1] Likes green."));
    // No call for a question, and none for a person with memory off.
    assert!(!sb.contains_key("Q: what is the date"));
    assert!(!sb.contains_key("I like jazz"));

    // Commits: the one-by-one path makes one per turn that wrote (7). The group makes one per
    // person for the turns that touch different memories: mia's first two together, her
    // correction (it rewords the role the first turn added) apart; sam's first apart from the
    // removal of the tea it added, which then goes with the last; lee's one.
    assert_eq!(remember_commits(&a).await, 7);
    assert_eq!(remember_commits(&b).await, 5);
}

#[tokio::test]
async fn a_group_at_the_memory_cap_drops_the_same_oldest() {
    let config = || ChatConfig {
        max_memories: 2,
        ..ChatConfig::default()
    };
    let script = [
        ("mia", "My role is analyst"),
        ("mia", "I like green"),
        ("mia", "I like blue"),
        ("mia", "I like red"),
    ];
    let a = one_by_one(config(), &script).await;
    let b = together(config(), &script).await;
    let mb = memories(&b).await;
    assert_eq!(memories(&a).await, mb);
    let texts: Vec<&str> = mb["mia"].iter().map(|m| m.1.as_str()).collect();
    assert_eq!(texts, ["Likes blue.", "Likes red."]);
    assert_eq!(shown(&a), shown(&b));
}

#[tokio::test]
async fn a_turn_that_cannot_be_curated_does_not_fail_the_others() {
    let script = [
        ("mia", "My role is analyst"),
        ("sam", "BOOM"),
        ("sam", "I like tea"),
        ("lee", "Correction: role is manager"),
    ];
    let wd = world(ChatConfig::default(), &script).await;
    let group: Vec<_> = wd
        .turns
        .iter()
        .enumerate()
        .map(|(k, (_, _, t))| (*t, at(k)))
        .collect();
    let done = wd.w.engine.remember_group(&wd.w.sys(), &group).await;
    assert!(done[0].is_ok());
    assert!(matches!(done[1], Err(ChatError::Model(_))));
    // The turn after the failed one, of the same person, is still curated and written.
    assert!(done[2].is_ok());
    assert!(done[3].is_ok());
    let m = memories(&wd).await;
    assert_eq!(m["mia"].len(), 1);
    assert_eq!(m["sam"].len(), 1);
    assert_eq!(m["sam"][0].1, "Likes tea.");
    assert_eq!(m["lee"][0].1, "Role is manager.");
}

#[tokio::test]
async fn unknown_turns_and_other_peoples_turns_are_per_turn_errors() {
    let wd = world(ChatConfig::default(), &[("mia", "My role is analyst")]).await;
    let real = wd.turns[0].2;
    let sam = wd.people["sam"];
    let done =
        wd.w.engine
            .remember_group(&wd.w.ctx(sam), &[(real, at(0)), (TurnId::new(), at(1))])
            .await;
    assert!(matches!(done[0], Err(ChatError::UnknownTurn(_))));
    assert!(matches!(done[1], Err(ChatError::UnknownTurn(_))));
    assert!(memories(&wd).await["mia"].is_empty());
    // As the system, the real one is written.
    let done =
        wd.w.engine
            .remember_group(&wd.w.sys(), &[(real, at(0))])
            .await;
    assert_eq!(done[0].as_ref().unwrap().len(), 1);
}
