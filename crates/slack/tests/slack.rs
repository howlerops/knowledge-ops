#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::*;
use ko_auth::{Clock, Secret};
use ko_kernel::*;
use ko_skills::{
    Action, ActionOutcome, ActionRegistry, SkillEngine, SkillError, SkillSettings, TriggerEvent,
};
use ko_slack::{SlackConfig, SlackPost};
use serde_json::{Value, json};

fn text_of(call: &Call) -> String {
    call.body["text"].as_str().unwrap_or_default().to_owned()
}

fn app_mention(id: &str, user: &str, text: &str, ts: &str, thread: Option<&str>) -> Value {
    event(id, "T1", user, "C1", text, ts, thread, false)
}

fn dm(id: &str, user: &str, text: &str, ts: &str, thread: Option<&str>) -> Value {
    event(id, "T1", user, &format!("D{user}"), text, ts, thread, true)
}

/// A tenant "acme" (team T1) with Ann (UANN) and Ben (UBEN), a public claim about renewals
/// and, when asked for, a claim only Ann may read.
async fn acme(w: &World, with_secret: bool) -> (T, PersonId, PersonId) {
    let t = w.tenant("acme", "T1").await;
    let ann = w.member(&t, "Ann Lee", "UANN").await;
    let ben = w.member(&t, "Ben Ray", "UBEN").await;
    let acme = t.entity("Acme").await;
    t.claim(acme, "renewal", "Acme renews every January.", &[])
        .await;
    if with_secret {
        let scope = t.private_scope(ann).await;
        t.claim(
            acme,
            "discount",
            "Acme gets a secret discount of 40 percent.",
            &[scope],
        )
        .await;
    }
    (t, ann, ben)
}

// ---- 1. signatures ---------------------------------------------------------------------------

#[tokio::test]
async fn bad_signature_and_stale_timestamp_are_401_and_do_nothing() {
    let w = World::new().await;
    let (t, _, _) = acme(&w, false).await;
    let head = t.head().await;
    let body = app_mention("Ev1", "UANN", "<@UBOT> When does Acme renew?", "1.1", None)
        .to_string()
        .into_bytes();
    let now = w.clock.now_ts();
    let good = w.sign(now, &body);

    let cases: Vec<(&str, Vec<(&str, String)>)> = vec![
        ("no headers", vec![]),
        (
            "wrong signature",
            vec![
                ("x-slack-request-timestamp", now.to_string()),
                ("x-slack-signature", w.sign(now, b"another body")),
            ],
        ),
        (
            "wrong secret",
            vec![
                ("x-slack-request-timestamp", now.to_string()),
                ("x-slack-signature", sign_with("not-the-secret", now, &body)),
            ],
        ),
        (
            "missing v0 prefix",
            vec![
                ("x-slack-request-timestamp", now.to_string()),
                ("x-slack-signature", good.replace("v0=", "")),
            ],
        ),
        (
            "not hex",
            vec![
                ("x-slack-request-timestamp", now.to_string()),
                ("x-slack-signature", "v0=zzzz".to_owned()),
            ],
        ),
        (
            "five minutes and a second old",
            vec![
                ("x-slack-request-timestamp", (now - 301).to_string()),
                ("x-slack-signature", w.sign(now - 301, &body)),
            ],
        ),
        (
            "five minutes and a second ahead",
            vec![
                ("x-slack-request-timestamp", (now + 301).to_string()),
                ("x-slack-signature", w.sign(now + 301, &body)),
            ],
        ),
        (
            "timestamp not signed",
            vec![
                ("x-slack-request-timestamp", (now + 1).to_string()),
                ("x-slack-signature", good.clone()),
            ],
        ),
        (
            "timestamp not a number",
            vec![
                ("x-slack-request-timestamp", "soon".to_owned()),
                ("x-slack-signature", good.clone()),
            ],
        ),
    ];
    for path in ["/slack/events", "/slack/commands"] {
        for (name, headers) in &cases {
            let (status, bytes) = w.raw(path, &body, "application/json", headers).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {name}");
            assert!(bytes.is_empty(), "{path}: {name}");
        }
    }
    w.surface.drain().await;
    assert!(w.slack.calls().is_empty(), "nothing was sent to Slack");
    assert!(w.model_requests().is_empty(), "no model was called");
    assert_eq!(t.head().await, head, "the graph is untouched");

    // Exactly five minutes either way is still inside the window (the user is unknown here,
    // so the only effect is the short reply).
    let stranger = app_mention("Ev2", "UNOBODY", "hello", "1.2", None)
        .to_string()
        .into_bytes();
    for skew in [-300, 300] {
        let at = now + skew;
        let (status, _) = w
            .raw(
                "/slack/events",
                &stranger,
                "application/json",
                &[
                    ("x-slack-request-timestamp", at.to_string()),
                    ("x-slack-signature", w.sign(at, &stranger)),
                ],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "skew {skew}");
    }
}

// ---- 2. url verification ---------------------------------------------------------------------

#[tokio::test]
async fn url_verification() {
    let w = World::new().await;
    let body = json!({ "type": "url_verification", "challenge": "3eZbrw1aBm2rZgRNFdxV2595E9CY3gmdALWMmHkvFXO7tYXAYM8P" });
    let status = w.event(body.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, bytes) = w
        .signed(
            "/slack/events",
            body.to_string().as_bytes(),
            "application/json",
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let reply: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        reply["challenge"],
        "3eZbrw1aBm2rZgRNFdxV2595E9CY3gmdALWMmHkvFXO7tYXAYM8P"
    );
    // Unsigned, the challenge is not answered.
    let (status, bytes) = w
        .raw(
            "/slack/events",
            body.to_string().as_bytes(),
            "application/json",
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(bytes.is_empty());
    assert!(w.slack.calls().is_empty());
}

// ---- 3. duplicates ---------------------------------------------------------------------------

#[tokio::test]
async fn duplicate_event_is_handled_once() {
    let w = World::new().await;
    acme(&w, false).await;
    w.cite("January");
    let ev = app_mention(
        "EvDUP",
        "UANN",
        "<@UBOT> When does Acme renew?",
        "1700000001.000100",
        None,
    );
    assert_eq!(w.event(ev.clone()).await, StatusCode::OK);
    assert_eq!(w.event(ev.clone()).await, StatusCode::OK);
    assert_eq!(w.event(ev).await, StatusCode::OK);
    assert_eq!(w.slack.posts().len(), 1, "one acknowledgement");
    assert_eq!(w.slack.updates().len(), 1, "one answer");
    let routers = w
        .model_requests()
        .iter()
        .filter(|r| r.purpose == ko_models::Purpose::Router)
        .count();
    assert_eq!(routers, 1, "the question was asked once");
}

// ---- 4. identity -----------------------------------------------------------------------------

#[tokio::test]
async fn unmapped_user_reads_nothing() {
    let w = World::new().await;
    let (t, _, _) = acme(&w, false).await;
    w.cite("January");
    let head = t.head().await;

    // A Slack user nobody mapped, in a known workspace.
    w.event(app_mention(
        "Ev1",
        "USTRANGER",
        "<@UBOT> When does Acme renew?",
        "1.1",
        None,
    ))
    .await;
    // A workspace nobody mapped.
    w.event(event(
        "Ev2",
        "TOTHER",
        "UANN",
        "C9",
        "<@UBOT> When does Acme renew?",
        "2.1",
        None,
        false,
    ))
    .await;
    // A direct message from a stranger.
    w.event(dm("Ev3", "USTRANGER", "When does Acme renew?", "3.1", None))
        .await;
    // A slash command from a stranger is answered ephemerally, in the response.
    let (status, reply) = w
        .command(&[
            ("command", "/ask"),
            ("text", "When does Acme renew?"),
            ("user_id", "USTRANGER"),
            ("team_id", "T1"),
            ("channel_id", "C1"),
        ])
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(reply["text"].as_str().unwrap().contains("know who you are"));

    let posts = w.slack.posts();
    assert_eq!(posts.len(), 3);
    for p in &posts {
        assert!(
            text_of(p).contains("know who you are here"),
            "{}",
            text_of(p)
        );
    }
    assert_eq!(
        posts[0].body["thread_ts"], "1.1",
        "the channel reply is in the thread"
    );
    assert!(w.slack.updates().is_empty());
    assert!(w.model_requests().is_empty(), "no model saw anything");
    assert_eq!(t.head().await, head, "nothing was written");
    assert!(
        t.rt.chat
            .list_threads(&t.ctx(Actor::Person(t.admin)))
            .await
            .unwrap()
            .is_empty(),
        "no chat thread was made"
    );
}

// ---- 5. ack, then a cited answer in the thread -------------------------------------------------

#[tokio::test]
async fn mention_gets_ack_then_cited_answer_in_thread() {
    let w = World::new().await;
    let (t, _, _) = acme(&w, false).await;
    w.cite("January");
    w.event(app_mention(
        "Ev1",
        "UANN",
        "<@UBOT> When does Acme renew?",
        "1700000001.000100",
        None,
    ))
    .await;

    let calls = w.slack.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    // The acknowledgement comes first, in a thread of the question.
    assert_eq!(calls[0].method, "chat.postMessage");
    assert_eq!(calls[0].auth, format!("Bearer {BOT_TOKEN}"));
    assert_eq!(calls[0].body["channel"], "C1");
    assert_eq!(calls[0].body["thread_ts"], "1700000001.000100");
    assert_eq!(text_of(&calls[0]), "Looking into it.");
    // It is then replaced by the answer.
    assert_eq!(calls[1].method, "chat.update");
    assert_eq!(calls[1].body["channel"], "C1");
    assert_eq!(calls[1].body["ts"], "1700000100.000000", "the ack's own ts");
    let blocks = calls[1].body["blocks"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "section");
    assert_eq!(blocks[0]["text"]["text"], "Here you go [1].");
    let context = blocks.last().unwrap();
    assert_eq!(context["type"], "context");
    let elements = context["elements"].as_array().unwrap();
    assert_eq!(elements[0]["text"], "*Sources*");
    assert_eq!(elements[1]["text"], "1. Acme renews every January.");
    // The mention is not part of the question.
    let router = w
        .model_requests()
        .into_iter()
        .find(|r| r.purpose == ko_models::Purpose::Router)
        .unwrap();
    let prompt = prompt_of(&router);
    assert!(
        prompt.contains("Question: When does Acme renew?"),
        "{prompt}"
    );
    assert!(!prompt.contains("UBOT"));
    // Questions in channels are metered for the tenant.
    let totals =
        w.rt.meter()
            .totals(
                t.id,
                ts() - chrono::Duration::days(1),
                ts() + chrono::Duration::days(1),
            )
            .await;
    assert_eq!(totals.get(&ko_control::Metric::Questions), Some(&1));
}

#[tokio::test]
async fn slash_ask_posts_the_question_and_the_answer() {
    let w = World::new().await;
    acme(&w, false).await;
    w.cite("January");
    let (status, _) = w
        .command(&[
            ("command", "/ask"),
            ("text", "When does Acme renew?"),
            ("user_id", "UANN"),
            ("team_id", "T1"),
            ("channel_id", "C1"),
        ])
        .await;
    assert_eq!(status, StatusCode::OK);
    let calls = w.slack.calls();
    assert_eq!(calls.len(), 2);
    assert!(text_of(&calls[0]).starts_with("> When does Acme renew?"));
    assert!(
        calls[0].body.get("thread_ts").is_none(),
        "a command has no thread yet"
    );
    assert_eq!(calls[1].method, "chat.update");
    assert!(
        calls[1].body["blocks"][0]["text"]["text"]
            .as_str()
            .unwrap()
            .starts_with("> When does Acme renew?")
    );

    // A follow-up in the thread of that answer carries its context.
    w.event(app_mention(
        "Ev2",
        "UANN",
        "<@UBOT> and when does it end?",
        "1700000009.000100",
        Some("1700000100.000000"),
    ))
    .await;
    let routers: Vec<String> = w
        .model_requests()
        .iter()
        .filter(|r| r.purpose == ko_models::Purpose::Router)
        .map(prompt_of)
        .collect();
    assert_eq!(routers.len(), 2);
    assert!(
        routers[1].contains("When does Acme renew?"),
        "{}",
        routers[1]
    );
}

// ---- 6. follow-ups -----------------------------------------------------------------------------

#[tokio::test]
async fn follow_up_in_thread_carries_context() {
    let w = World::new().await;
    let (t, ann, _) = acme(&w, false).await;
    w.cite("January");
    // Channel: the second mention is in the thread of the first.
    w.event(app_mention(
        "Ev1",
        "UANN",
        "<@UBOT> When does Acme renew?",
        "1700000001.000100",
        None,
    ))
    .await;
    w.event(app_mention(
        "Ev2",
        "UANN",
        "<@UBOT> and the month after?",
        "1700000002.000100",
        Some("1700000001.000100"),
    ))
    .await;
    let routers: Vec<String> = w
        .model_requests()
        .iter()
        .filter(|r| r.purpose == ko_models::Purpose::Router)
        .map(prompt_of)
        .collect();
    assert_eq!(routers.len(), 2);
    assert!(
        !routers[0].contains("User:"),
        "the first question has no history"
    );
    assert!(
        routers[1].contains("User: When does Acme renew?"),
        "{}",
        routers[1]
    );
    assert!(
        routers[1].contains("Assistant: Here you go [1]."),
        "{}",
        routers[1]
    );
    // Both answers are in the same Slack thread; a different thread starts fresh.
    let posts = w.slack.posts();
    assert_eq!(posts[0].body["thread_ts"], "1700000001.000100");
    assert_eq!(posts[1].body["thread_ts"], "1700000001.000100");
    w.event(app_mention(
        "Ev3",
        "UANN",
        "<@UBOT> and the month after?",
        "1700000003.000100",
        None,
    ))
    .await;
    let routers: Vec<String> = w
        .model_requests()
        .iter()
        .filter(|r| r.purpose == ko_models::Purpose::Router)
        .map(prompt_of)
        .collect();
    assert!(
        !routers[2].contains("When does Acme renew?"),
        "a new thread has no history"
    );

    // Direct messages: one chat thread per Slack thread, so a follow-up has the context too.
    w.event(dm(
        "Ev4",
        "UANN",
        "When does Acme renew?",
        "1700000010.000100",
        None,
    ))
    .await;
    w.event(dm(
        "Ev5",
        "UANN",
        "and the month after?",
        "1700000011.000100",
        Some("1700000010.000100"),
    ))
    .await;
    let ctx = t.ctx(Actor::Person(ann));
    let threads = t.rt.chat.list_threads(&ctx).await.unwrap();
    assert_eq!(threads.len(), 1, "one chat thread for one Slack thread");
    let view = t.rt.chat.thread(&ctx, threads[0].0.id).await.unwrap();
    assert_eq!(view.turns.len(), 2);
    let last = w
        .model_requests()
        .iter()
        .filter(|r| r.purpose == ko_models::Purpose::Router)
        .map(prompt_of)
        .next_back()
        .unwrap();
    assert!(last.contains("When does Acme renew?"), "{last}");
    // The reply of a direct message is threaded under the question.
    let dm_posts: Vec<Call> = w
        .slack
        .posts()
        .into_iter()
        .filter(|c| c.body["channel"] == "DUANN")
        .collect();
    assert_eq!(dm_posts[0].body["thread_ts"], "1700000010.000100");
}

// ---- 6b. follow-ups in a channel thread get the subject guard (spec 0061, 0065) ----------------

/// The Router prompts of channel questions so far (`Person: there`: a plain member; the
/// asker's own probe for a direct-message hint says `Person: Ann` and is not counted).
fn router_prompts(w: &World) -> Vec<String> {
    w.model_requests()
        .iter()
        .filter(|r| r.purpose == ko_models::Purpose::Router)
        .map(prompt_of)
        .filter(|p| p.starts_with("Person: there"))
        .collect()
}

const GUARD: &str = "Subjects the conversation has been about";

#[tokio::test]
async fn a_channel_follow_up_that_names_nothing_is_given_the_thread_subject() {
    let mut w = World::new().await;
    let (_t, _, _) = acme(&w, false).await;
    w.cite("January");
    w.script.lock().unwrap().router_echo = true;
    w.event(app_mention(
        "Ev1",
        "UANN",
        "<@UBOT> When does Acme renew?",
        "1700000001.000100",
        None,
    ))
    .await;
    assert_eq!(router_prompts(&w).len(), 1);
    // A new surface (a restart): the subject must have been kept with the thread.
    w.new_surface();
    w.event(app_mention(
        "Ev2",
        "UANN",
        "<@UBOT> when does it renew again?",
        "1700000002.000100",
        Some("1700000001.000100"),
    ))
    .await;
    let routers = router_prompts(&w);
    // The router was asked twice about the follow-up; the second time with the subject listed.
    assert_eq!(routers.len(), 3, "{routers:?}");
    assert!(!routers[1].contains(GUARD), "{}", routers[1]);
    assert!(routers[2].contains(GUARD), "{}", routers[2]);
    assert!(routers[2].contains("Acme"), "{}", routers[2]);

    // A question that is not a follow-up, or one that names its subject, is not second-guessed.
    w.event(app_mention(
        "Ev3",
        "UANN",
        "<@UBOT> when does Acme renew again?",
        "1700000003.000100",
        Some("1700000001.000100"),
    ))
    .await;
    assert_eq!(router_prompts(&w).len(), 4);
    // A different thread starts with no subject: nothing to hand the router.
    w.event(app_mention(
        "Ev4",
        "UANN",
        "<@UBOT> when does it renew again?",
        "1700000004.000100",
        None,
    ))
    .await;
    let routers = router_prompts(&w);
    assert_eq!(routers.len(), 5, "{routers:?}");
    assert!(!routers[4].contains(GUARD), "{}", routers[4]);
}

#[tokio::test]
async fn the_thread_subject_is_only_used_while_a_plain_member_may_read_it() {
    let w = World::new().await;
    let (t, _, _) = acme(&w, false).await;
    w.cite("January");
    w.script.lock().unwrap().router_echo = true;
    w.event(app_mention(
        "Ev1",
        "UANN",
        "<@UBOT> When does Acme renew?",
        "1700000001.000100",
        None,
    ))
    .await;
    // Acme becomes unreadable to members (a label only leads and admins hold, as `internal`
    // is for no one): the thread's remembered subject must not reach the router.
    {
        use ko_kernel::{BranchName, Cause, Label, LabelSet};
        let sys = t.ctx(Actor::System);
        let view = t.rt.graph.view(&sys, &ko_store::Ref::main()).await.unwrap();
        let mut node = view
            .nodes_of_type(&TypeName::new("Company"))
            .await
            .unwrap()
            .remove(0)
            .into_inner();
        node.labels = LabelSet::from_labels([Label::new("internal").unwrap()]);
        let mut tx = t.rt.graph.tx(&sys, &BranchName::main()).await.unwrap();
        tx.put_node(node).unwrap();
        tx.commit_at(Cause::Human, "hide", Vec::new(), ts())
            .await
            .unwrap();
    }
    w.event(app_mention(
        "Ev2",
        "UANN",
        "<@UBOT> when does it renew again?",
        "1700000002.000100",
        Some("1700000001.000100"),
    ))
    .await;
    let routers = router_prompts(&w);
    assert_eq!(routers.len(), 2, "no second attempt: {routers:?}");
    assert!(!routers[1].contains(GUARD), "{}", routers[1]);
}

// ---- 7. channels never use restricted knowledge --------------------------------------------------

#[tokio::test]
async fn channel_answer_never_uses_restricted_knowledge_but_dm_does() {
    let w = World::new().await;
    let (_t, _ann, _ben) = acme(&w, true).await;
    w.cite("discount");

    // Ben asks in the channel: nothing public answers, and his own access has nothing either.
    let mark = w.model_requests().len();
    w.event(app_mention(
        "Ev1",
        "UBEN",
        "<@UBOT> What is the Acme discount?",
        "1.1",
        None,
    ))
    .await;
    assert!(
        !w.sent_since(mark).contains("secret discount"),
        "restricted text never reached a model for Ben"
    );
    let updates = w.slack.updates();
    assert_eq!(updates.len(), 1);
    assert!(!text_of(&updates[0]).contains("40"));
    assert!(
        !text_of(&updates[0]).contains("direct message"),
        "no hint for Ben"
    );

    // Ann asks the same in the channel: the public answer is empty, hers would not be.
    w.event(app_mention(
        "Ev2",
        "UANN",
        "<@UBOT> What is the Acme discount?",
        "2.1",
        None,
    ))
    .await;
    let updates = w.slack.updates();
    assert_eq!(updates.len(), 2);
    assert_eq!(
        text_of(&updates[1]),
        "I can answer that in a direct message."
    );
    assert!(
        !w.slack.everything().contains("40 percent"),
        "the channel never saw it"
    );
    assert!(!w.slack.everything().contains("secret discount"));

    // In a direct message the same question is answered from her own access.
    w.event(dm("Ev3", "UANN", "What is the Acme discount?", "3.1", None))
        .await;
    let updates = w.slack.updates();
    assert_eq!(updates.len(), 3);
    let blocks = updates[2].body["blocks"].as_array().unwrap();
    assert!(
        blocks[0]["text"]["text"]
            .as_str()
            .unwrap()
            .contains("Here you go")
    );
    let sources = blocks.last().unwrap()["elements"].to_string();
    assert!(
        sources.contains("secret discount of 40 percent"),
        "{sources}"
    );
    assert_eq!(updates[2].body["channel"], "DUANN");
}

// ---- 6b. conflicts -------------------------------------------------------------------------------

#[tokio::test]
async fn an_answer_with_an_open_disagreement_says_so_and_names_who_is_asked() {
    let w = World::new().await;
    let (t, ann, _) = acme(&w, false).await;
    let subject = {
        let v =
            t.rt.graph
                .view(&t.sys(), &ko_store::Ref::main())
                .await
                .unwrap();
        v.nodes_of_type(&TypeName::new("Company")).await.unwrap()[0].id
    };
    let june = t
        .claim(subject, "renewal", "Acme renews every June.", &[])
        .await;
    let jan = t
        .all::<Claim>()
        .await
        .into_iter()
        .find(|c| c.value.statement.contains("January"))
        .unwrap()
        .value
        .id;
    t.open_conflict(vec![jan, june], Some(ann)).await;
    w.cite("renews");
    w.event(app_mention(
        "Ev1",
        "UBEN",
        "<@UBOT> When does Acme renew?",
        "1.1",
        None,
    ))
    .await;
    let update = &w.slack.updates()[0];
    let blocks = update.body["blocks"].to_string();
    assert!(blocks.contains("open disagreement"), "{blocks}");
    assert!(
        blocks.contains("Ann Lee has been asked to settle it"),
        "{blocks}"
    );
}

// ---- 8. interviews by direct message ------------------------------------------------------------------

#[tokio::test]
async fn dm_interview_turns_and_pause() {
    let w = World::new().await;
    let (t, ann, _) = acme(&w, false).await;
    w.cite("January");
    let sources = || async {
        t.all::<Source>()
            .await
            .into_iter()
            .filter(|s| s.value.kind == SourceKind::InterviewTurn)
            .count()
    };

    // /interview starts one: the first question arrives in the direct message.
    let (status, reply) = w
        .command(&[
            ("command", "/interview"),
            ("text", "deployments"),
            ("user_id", "UANN"),
            ("team_id", "T1"),
            ("channel_id", "C1"),
        ])
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply["response_type"], "ephemeral");
    assert_eq!(w.slack.of("conversations.open").len(), 1);
    assert_eq!(w.slack.of("conversations.open")[0].body["users"], "UANN");
    let posts = w.slack.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].body["channel"], "DUANN");
    assert_eq!(text_of(&posts[0]), "Tell me more.");
    let ivs = t.all::<Interview>().await;
    assert_eq!(ivs.len(), 1);
    assert_eq!(ivs[0].value.status, InterviewStatus::Active);
    assert_eq!(ivs[0].value.topic, "deployments");

    // Each direct-message reply is one interview turn.
    w.event(dm("Ev1", "UANN", "We deploy on Fridays.", "1.1", None))
        .await;
    assert_eq!(sources().await, 1);
    let posts = w.slack.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[1].body["channel"], "DUANN");
    assert!(posts[1].body.get("thread_ts").is_none());
    assert_eq!(text_of(&posts[1]), "Tell me more.");
    assert!(
        w.slack.updates().is_empty(),
        "interview turns are not questions"
    );

    // "stop" pauses it, and a question afterwards is a question.
    w.event(dm("Ev2", "UANN", "Stop", "2.1", None)).await;
    assert!(text_of(&w.slack.posts()[2]).starts_with("Paused."));
    assert_eq!(
        sources().await,
        1,
        "the stop word is not an interview answer"
    );
    w.event(dm("Ev3", "UANN", "When does Acme renew?", "3.1", None))
        .await;
    assert_eq!(sources().await, 1, "a paused interview takes no replies");
    assert_eq!(w.slack.updates().len(), 1, "it was answered as a question");
    assert_eq!(
        t.all::<Interview>().await[0].value.status,
        InterviewStatus::Active
    );

    // /interview resumes with the last question, and replies count again.
    w.command(&[
        ("command", "/interview"),
        ("text", ""),
        ("user_id", "UANN"),
        ("team_id", "T1"),
        ("channel_id", "C1"),
    ])
    .await;
    assert_eq!(
        t.all::<Interview>().await.len(),
        1,
        "resumed, not restarted"
    );
    let last = w.slack.posts().into_iter().last().unwrap();
    assert!(
        text_of(&last).starts_with("Welcome back."),
        "{}",
        text_of(&last)
    );
    assert!(text_of(&last).contains("Tell me more."));
    w.event(dm(
        "Ev4",
        "UANN",
        "Rollbacks take ten minutes.",
        "4.1",
        None,
    ))
    .await;
    assert_eq!(sources().await, 2);

    // "later" pauses as well.
    w.event(dm("Ev5", "UANN", "later.", "5.1", None)).await;
    assert!(text_of(&w.slack.posts().into_iter().last().unwrap()).starts_with("Paused."));

    // When the interviewer is done the session is completed and its replies are queued.
    w.command(&[
        ("command", "/interview"),
        ("text", ""),
        ("user_id", "UANN"),
        ("team_id", "T1"),
        ("channel_id", "C1"),
    ])
    .await;
    w.script.lock().unwrap().interview_done = true;
    w.event(dm("Ev6", "UANN", "That is all.", "6.1", None))
        .await;
    assert_eq!(
        t.all::<Interview>().await[0].value.status,
        InterviewStatus::Completed
    );
    assert!(text_of(&w.slack.posts().into_iter().last().unwrap()).contains("Thank you"));
    assert_eq!(sources().await, 3);
    // Only Ann's own replies, stored as hers.
    for s in t
        .all::<Source>()
        .await
        .into_iter()
        .filter(|s| s.value.kind == SourceKind::InterviewTurn)
    {
        assert_eq!(s.value.author, Some(ann));
    }
}

#[tokio::test]
async fn a_scheduled_invitation_starts_the_interview_in_a_direct_message() {
    let w = World::new().await;
    let (t, ann, ben) = acme(&w, false).await;
    let ctx = t.ctx(Actor::Person(ann));
    let iv =
        t.rt.sessions
            .self_start(&ctx, "Onboarding", InterviewMode::Text, "en", ts())
            .await
            .unwrap();
    // The Slack user must be the person's own.
    let err = w
        .surface
        .start_scheduled_interview(t.id, ann, "UBEN", iv.value.id)
        .await
        .unwrap_err();
    assert_eq!(err, ko_slack::SlackError::UnknownIdentity);
    let err = w
        .surface
        .start_scheduled_interview(t.id, ben, "UBEN", iv.value.id)
        .await
        .unwrap_err();
    assert_eq!(
        err,
        ko_slack::SlackError::Internal,
        "Ben has no such interview"
    );
    assert!(w.slack.posts().is_empty());

    w.surface
        .start_scheduled_interview(t.id, ann, "UANN", iv.value.id)
        .await
        .unwrap();
    let posts = w.slack.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].body["channel"], "DUANN");
    assert_eq!(
        t.all::<Interview>().await[0].value.status,
        InterviewStatus::Active
    );
}

// ---- 9. two workspaces ----------------------------------------------------------------------------------

#[tokio::test]
async fn two_workspaces_two_tenants_do_not_mix() {
    let w = World::new().await;
    let (a, ann_a, _) = acme(&w, false).await;
    // The same Slack user id in a second workspace is a different person of another tenant.
    let b = w.tenant("globex", "T2").await;
    let ann_b = w.member(&b, "Ann Other", "UANN").await;
    let globex = b.entity("Globex").await;
    b.claim(globex, "renewal", "Globex renews every March.", &[])
        .await;
    w.cite("renews");

    w.event(event(
        "Ev1",
        "T2",
        "UANN",
        "C2",
        "<@UBOT> When does Acme renew?",
        "1.1",
        None,
        false,
    ))
    .await;
    let updates = w.slack.updates();
    assert_eq!(updates.len(), 1);
    assert!(
        !text_of(&updates[0]).contains("Here you go"),
        "Acme's knowledge is not Globex's"
    );
    assert!(
        !w.sent_since(0).contains("January"),
        "a model never saw the other tenant's claim"
    );

    let mark = w.model_requests().len();
    w.event(event(
        "Ev2",
        "T2",
        "UANN",
        "C2",
        "<@UBOT> When does Globex renew?",
        "2.1",
        None,
        false,
    ))
    .await;
    let updates = w.slack.updates();
    assert!(
        updates[1].body["blocks"]
            .to_string()
            .contains("Globex renews every March.")
    );
    assert!(!w.sent_since(mark).contains("January"));

    // And the other way round.
    let mark = w.model_requests().len();
    w.event(app_mention(
        "Ev3",
        "UANN",
        "<@UBOT> When does Globex renew?",
        "3.1",
        None,
    ))
    .await;
    assert!(!w.sent_since(mark).contains("renews every March"));
    assert!(!text_of(&w.slack.updates()[2]).contains("Here you go"));

    // Direct messages are the person's chat threads in their own tenant only.
    w.event(event(
        "Ev4",
        "T2",
        "UANN",
        "DUANN2",
        "When does Globex renew?",
        "4.1",
        None,
        true,
    ))
    .await;
    assert_eq!(
        b.rt.chat
            .list_threads(&b.ctx(Actor::Person(ann_b)))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        a.rt.chat
            .list_threads(&a.ctx(Actor::Person(ann_a)))
            .await
            .unwrap()
            .is_empty()
    );
    // Usage is metered per tenant.
    let day = chrono::Duration::days(1);
    let m = |t: &T| {
        let rt = w.rt.clone();
        let id = t.id;
        async move { rt.meter().totals(id, ts() - day, ts() + day).await }
    };
    assert_eq!(m(&a).await.get(&ko_control::Metric::Questions), Some(&1));
    assert_eq!(m(&b).await.get(&ko_control::Metric::Questions), Some(&3));
}

// ---- 10. slack.post --------------------------------------------------------------------------------------

#[tokio::test]
async fn slack_post_action_respects_allowed_actions() {
    let w = World::new().await;
    let post = Arc::new(SlackPost::new(&w.slack.config()));

    // The action itself.
    assert_eq!(post.name(), "slack.post");
    assert_eq!(post.input_schema()["required"], json!(["channel", "text"]));
    let sent = post
        .execute(
            TenantId::new(),
            &json!({ "channel": "C42", "text": "Weekly digest", "thread_ts": "9.9" }),
        )
        .await
        .unwrap();
    assert_eq!(sent, "posted");
    let call = &w.slack.posts()[0];
    assert_eq!(call.auth, format!("Bearer {BOT_TOKEN}"));
    assert_eq!(call.body["channel"], "C42");
    assert_eq!(call.body["text"], "Weekly digest");
    assert_eq!(call.body["thread_ts"], "9.9");
    for bad in [
        json!({ "text": "x" }),
        json!({ "channel": "C42" }),
        json!({ "channel": "C42", "text": "  " }),
        json!({ "channel": "../admin", "text": "x" }),
        json!({ "channel": "C42", "text": "x".repeat(4000) }),
    ] {
        assert!(post.execute(TenantId::new(), &bad).await.is_err(), "{bad}");
    }
    assert_eq!(
        w.slack.posts().len(),
        1,
        "refused arguments never reach Slack"
    );

    // Registered like any other action, a tenant that has not allowed it cannot use it.
    let t = w.tenant("acme", "T1").await;
    let registry = ActionRegistry::new().with(post.clone());
    let admin_ctx = t.ctx(Actor::Person(t.admin));
    let admin_role = t
        .all::<Role>()
        .await
        .into_iter()
        .find(|r| r.value.name == "admin")
        .unwrap()
        .value
        .id;
    let skill = |actions: Vec<&str>, delivery: Vec<Delivery>| Skill {
        id: SkillId::new(),
        name: "digest".into(),
        instructions: "Write the weekly digest.".into(),
        tools: vec![],
        triggers: vec![Trigger::OnDemand],
        delivery,
        actions: actions.into_iter().map(str::to_owned).collect(),
        audience_roles: vec![admin_role],
        enabled: true,
    };
    let engine = |settings: SkillSettings| {
        SkillEngine::new(
            t.rt.graph.clone(),
            t.rt.models.clone(),
            ko_answer::AnswerEngine::new(
                t.rt.graph.clone(),
                t.rt.models.clone(),
                ko_answer::AnswerConfig::default(),
            ),
            registry.clone(),
            settings,
        )
    };
    let allowed = |names: &[&str], regulated: bool, regulated_names: &[&str]| SkillSettings {
        allowed_actions: names.iter().map(|s| (*s).to_owned()).collect(),
        regulated,
        regulated_actions: regulated_names.iter().map(|s| (*s).to_owned()).collect(),
    };

    // Not allowed: the skill cannot even be saved, and a Slack delivery is not made.
    let denied = engine(allowed(&[], false, &[]));
    let with_action = skill(vec!["slack.post"], vec![Delivery::App]);
    assert!(matches!(
        denied.save(&admin_ctx, with_action, ts()).await,
        Err(SkillError::Invalid(_))
    ));
    let delivering = skill(
        vec![],
        vec![Delivery::Slack {
            channel: "C42".into(),
        }],
    );
    denied
        .save(&admin_ctx, delivering.clone(), ts())
        .await
        .unwrap();
    let run = denied
        .run(
            &t.sys(),
            delivering.id,
            t.admin,
            TriggerEvent::OnDemand,
            ts(),
        )
        .await
        .unwrap();
    assert!(run.delivered.is_empty(), "{:?}", run.delivered);
    assert_eq!(w.slack.posts().len(), 1, "nothing was posted");

    // Allowed: the action runs when a skill requests it, and the delivery is made.
    w.script.lock().unwrap().skill = json!({
        "output": "Weekly digest",
        "actions": [{ "name": "slack.post", "args": { "channel": "C42", "text": "From a skill" } }]
    });
    let open = engine(allowed(&["slack.post"], false, &[]));
    let requesting = skill(
        vec!["slack.post"],
        vec![
            Delivery::App,
            Delivery::Slack {
                channel: "C43".into(),
            },
        ],
    );
    open.save(&admin_ctx, requesting.clone(), ts())
        .await
        .unwrap();
    let run = open
        .run(
            &t.sys(),
            requesting.id,
            t.admin,
            TriggerEvent::OnDemand,
            ts(),
        )
        .await
        .unwrap();
    assert_eq!(
        run.actions[0].outcome,
        ActionOutcome::Executed("posted".into())
    );
    assert_eq!(run.delivered.len(), 2);
    let posts = w.slack.posts();
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[1].body["text"], "From a skill");
    assert_eq!(posts[2].body["channel"], "C43");

    // A regulated tenant also needs it on the regulated list.
    let regulated = engine(allowed(&["slack.post"], true, &[]));
    assert!(matches!(
        regulated.save(&admin_ctx, requesting.clone(), ts()).await,
        Err(SkillError::Invalid(_))
    ));
}

// ---- 11. secrets ------------------------------------------------------------------------------------------

#[tokio::test]
async fn tokens_never_in_debug_or_errors() {
    let w = World::new().await;
    let config = w.slack.config();
    let post = SlackPost::new(&config);
    let shown = [
        format!("{config:?}"),
        format!("{:?}", w.surface),
        format!("{post:?}"),
        format!("{:?}", config.bot_token),
    ]
    .join("\n");
    for secret in [BOT_TOKEN, SIGNING_SECRET] {
        assert!(!shown.contains(secret), "{shown}");
    }

    // Errors from every kind of failure.
    let mut messages = Vec::new();
    let args = json!({ "channel": "C42", "text": "hello" });
    *w.slack.fail.lock().unwrap() = Some("invalid_auth".to_owned());
    messages.push(post.execute(TenantId::new(), &args).await.unwrap_err());
    // Slack's own text is not echoed unless it is a plain error code.
    *w.slack.fail.lock().unwrap() = Some(format!("bad {BOT_TOKEN}"));
    messages.push(post.execute(TenantId::new(), &args).await.unwrap_err());
    *w.slack.fail.lock().unwrap() = None;
    *w.slack.status.lock().unwrap() = Some(503);
    messages.push(post.execute(TenantId::new(), &args).await.unwrap_err());
    *w.slack.status.lock().unwrap() = None;
    // Nothing listens there.
    let dead = SlackConfig {
        signing_secret: Secret::new(SIGNING_SECRET),
        bot_token: Secret::new(BOT_TOKEN),
        api_base: url::Url::parse("http://127.0.0.1:1/api/").unwrap(),
    };
    messages.push(
        SlackPost::new(&dead)
            .execute(TenantId::new(), &args)
            .await
            .unwrap_err(),
    );
    assert!(messages[0].contains("invalid_auth"));
    assert!(
        messages.iter().all(|m| !m.contains(BOT_TOKEN)
            && !m.contains(SIGNING_SECRET)
            && !m.contains("127.0.0.1")),
        "{messages:?}"
    );

    // The surface survives Slack being down: nothing is posted, nothing panics.
    acme(&w, false).await;
    w.cite("January");
    *w.slack.status.lock().unwrap() = Some(500);
    w.event(app_mention(
        "Ev1",
        "UANN",
        "<@UBOT> When does Acme renew?",
        "1.1",
        None,
    ))
    .await;
    for e in [
        ko_slack::SlackError::Transport,
        ko_slack::SlackError::Status(500),
        ko_slack::SlackError::Api("channel_not_found".into()),
        ko_slack::SlackError::Malformed,
    ] {
        let s = format!("{e} {e:?}");
        assert!(!s.contains(BOT_TOKEN));
    }
}

// ---- 0050: state that survives a restart ---------------------------------------------------------------

#[tokio::test]
async fn channel_context_survives_a_new_surface() {
    let mut w = World::new().await;
    let (t, _, _) = acme(&w, false).await;
    w.cite("January");
    w.event(app_mention(
        "Ev1",
        "UANN",
        "<@UBOT> When does Acme renew?",
        "1700000001.000100",
        None,
    ))
    .await;
    // No Person node stands in for the channel any more.
    let people: Vec<String> = t
        .all::<Person>()
        .await
        .into_iter()
        .map(|p| p.value.display_name)
        .collect();
    assert!(
        people.iter().all(|n| !n.contains("public profile")),
        "{people:?}"
    );

    w.new_surface();
    w.event(app_mention(
        "Ev2",
        "UANN",
        "<@UBOT> and the month after?",
        "1700000002.000100",
        Some("1700000001.000100"),
    ))
    .await;
    let routers: Vec<String> = w
        .model_requests()
        .iter()
        .filter(|r| r.purpose == ko_models::Purpose::Router)
        .map(prompt_of)
        .collect();
    assert_eq!(routers.len(), 2);
    assert!(
        routers[1].contains("User: When does Acme renew?"),
        "{}",
        routers[1]
    );
    assert!(
        routers[1].contains("Assistant: Here you go [1]."),
        "{}",
        routers[1]
    );
    // What is kept holds public answers only, is internal, and is not a Person.
    let sys = t.ctx(Actor::System);
    let view = t.rt.graph.view(&sys, &ko_store::Ref::main()).await.unwrap();
    let kept = ko_store::Store::nodes_by_type(
        &*t.rt.graph.system_store(&sys).unwrap(),
        &sys,
        &ko_store::Ref::main(),
        &TypeName::new("SlackConversation"),
    )
    .await
    .unwrap();
    assert_eq!(kept.len(), 1);
    assert!(kept[0].labels.contains(&Label::new("internal").unwrap()));
    // Not readable by a member, whoever asks.
    let ann_view =
        t.rt.graph
            .view(&t.ctx(Actor::Person(t.admin)), &ko_store::Ref::main())
            .await
            .unwrap();
    assert!(ann_view.node(kept[0].id).await.unwrap().is_none());
    assert!(view.node(kept[0].id).await.unwrap().is_some());
}

#[tokio::test]
async fn paused_interview_stays_paused_across_a_new_surface() {
    let mut w = World::new().await;
    let (t, ann, _) = acme(&w, false).await;
    w.cite("January");
    let sources = || async {
        t.all::<Source>()
            .await
            .into_iter()
            .filter(|s| s.value.kind == SourceKind::InterviewTurn)
            .count()
    };
    w.command(&[
        ("command", "/interview"),
        ("text", "deployments"),
        ("user_id", "UANN"),
        ("team_id", "T1"),
        ("channel_id", "C1"),
    ])
    .await;
    w.event(dm("Ev1", "UANN", "We deploy on Fridays.", "1.1", None))
        .await;
    assert_eq!(sources().await, 1);
    w.event(dm("Ev2", "UANN", "later", "2.1", None)).await;
    assert!(text_of(&w.slack.posts().into_iter().last().unwrap()).starts_with("Paused."));

    // A restart forgets nothing: the next message is a question, not an interview answer.
    w.new_surface();
    w.event(dm("Ev3", "UANN", "When does Acme renew?", "3.1", None))
        .await;
    assert_eq!(sources().await, 1, "still paused");
    assert_eq!(w.slack.updates().len(), 1, "answered as a question");
    let sys_ctx = t.ctx(Actor::Person(ann));
    let iv = t.all::<Interview>().await[0].value.id;
    assert!(t.rt.sessions.is_paused(&sys_ctx, iv).await.unwrap());

    // /interview on the new surface resumes it; replies count again.
    w.command(&[
        ("command", "/interview"),
        ("text", ""),
        ("user_id", "UANN"),
        ("team_id", "T1"),
        ("channel_id", "C1"),
    ])
    .await;
    assert!(!t.rt.sessions.is_paused(&sys_ctx, iv).await.unwrap());
    w.event(dm(
        "Ev4",
        "UANN",
        "Rollbacks take ten minutes.",
        "4.1",
        None,
    ))
    .await;
    assert_eq!(sources().await, 2);
}

// ---- files -----------------------------------------------------------------------------------

const TERMS: &[u8] = b"Payment terms are net 45 days for Acme.\n";

#[tokio::test]
async fn dm_file_becomes_a_personal_item_attached_to_the_conversation() {
    use ko_files::{ItemFilter, Placement, Target, ThreadId};
    let w = World::new().await;
    let (t, ann, ben) = acme(&w, false).await;
    let url = w.slack.serve_file("terms.txt", TERMS);

    let status = w
        .event(file_event(
            "EvF1",
            "T1",
            "UANN",
            "DUANN",
            "",
            "1.1",
            true,
            &[("terms.txt", "text/plain", &url, TERMS.len() as u64)],
        ))
        .await;
    assert_eq!(status, StatusCode::OK);

    // Fetched with the bot token, kept as Ann's own, and no one else's.
    let fetches = w.slack.file_fetches.lock().unwrap().clone();
    assert_eq!(
        fetches,
        vec![("terms.txt".to_owned(), format!("Bearer {BOT_TOKEN}"))]
    );
    let files = t.rt.files().unwrap();
    let ann_ctx = t.ctx(Actor::Person(ann));
    let items = files.list(&ann_ctx, &ItemFilter::default()).await.unwrap();
    assert_eq!(items.len(), 1, "{items:?}");
    let item = &items[0];
    assert_eq!(item.title, "terms.txt");
    assert_eq!(item.uploader, ann);
    assert_eq!(item.placement, Placement::Personal);
    assert_eq!(files.download(&ann_ctx, item.id).await.unwrap(), TERMS);
    let ben_ctx = t.ctx(Actor::Person(ben));
    assert!(
        files
            .list(&ben_ctx, &ItemFilter::default())
            .await
            .unwrap()
            .is_empty()
    );

    // Attached to the chat thread of this Slack conversation (the thread is the message).
    let threads = t.rt.chat.list_threads(&ann_ctx).await.unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].0.title, "slack:DUANN:1.1");
    let target = Target::Thread(ThreadId::from(NodeId::from(threads[0].0.id)));
    let attached = files.attachments(&ann_ctx, target).await.unwrap();
    assert_eq!(attached.items.len(), 1);
    assert_eq!(attached.items[0].id, item.id);

    // Slack was told, in the same thread, what happened and who can see it.
    let posts = w.slack.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    let said = text_of(&posts[0]);
    assert!(
        said.contains("terms.txt") && said.contains("Only you"),
        "{said}"
    );
    assert_eq!(posts[0].body["thread_ts"], "1.1");

    // The file's text is read by the worker, as it is in a running server.
    ko_worker::Worker::new(w.rt.clone())
        .run_until_idle(ts())
        .await;

    // A question in that thread reads the file.
    let mark = w.model_requests().len();
    w.cite("Acme renews");
    let status = w
        .event(dm(
            "EvF2",
            "UANN",
            "What are the payment terms?",
            "1.2",
            Some("1.1"),
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        w.sent_since(mark).contains("net 45 days"),
        "the model was not given the file"
    );

    // The same bytes again keep the one item.
    w.event(file_event(
        "EvF3",
        "T1",
        "UANN",
        "DUANN",
        "",
        "2.1",
        true,
        &[("terms-copy.txt", "text/plain", &url, TERMS.len() as u64)],
    ))
    .await;
    assert_eq!(
        files
            .list(&ann_ctx, &ItemFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );

    // A link that is not Slack's is never fetched, and nothing is kept.
    let before = w.slack.file_fetches.lock().unwrap().len();
    w.event(file_event(
        "EvF4",
        "T1",
        "UANN",
        "DUANN",
        "",
        "3.1",
        true,
        &[("x.txt", "text/plain", "https://evil.example/steal.txt", 3)],
    ))
    .await;
    assert_eq!(w.slack.file_fetches.lock().unwrap().len(), before);
    assert_eq!(
        files
            .list(&ann_ctx, &ItemFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(text_of(w.slack.posts().last().unwrap()).contains("could not take"));

    // An unknown Slack user gets nothing kept.
    w.event(file_event(
        "EvF5",
        "T1",
        "UNOBODY",
        "DUNOBODY",
        "",
        "4.1",
        true,
        &[("terms.txt", "text/plain", &url, TERMS.len() as u64)],
    ))
    .await;
    assert_eq!(
        files
            .list(&t.ctx(Actor::System), &ItemFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(!w.slack.everything().contains(BOT_TOKEN));
}

#[tokio::test]
async fn channel_file_is_refused_politely() {
    use ko_files::ItemFilter;
    let w = World::new().await;
    let (t, _, _) = acme(&w, false).await;
    let url = w.slack.serve_file("terms.txt", TERMS);
    let head = t.head().await;
    let body = file_event(
        "EvC1",
        "T1",
        "UANN",
        "C1",
        "<@UBOT> please read this",
        "5.1",
        false,
        &[("terms.txt", "text/plain", &url, TERMS.len() as u64)],
    );
    assert_eq!(w.event(body).await, StatusCode::OK);

    assert!(
        w.slack.file_fetches.lock().unwrap().is_empty(),
        "a file shared in a channel is never fetched"
    );
    let posts = w.slack.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    let said = text_of(&posts[0]);
    assert!(said.contains("direct message"), "{said}");
    assert_eq!(posts[0].body["thread_ts"], "5.1");
    assert_eq!(t.head().await, head, "nothing was written");
    let files = t.rt.files().unwrap();
    assert!(
        files
            .list(&t.ctx(Actor::System), &ItemFilter::default())
            .await
            .unwrap()
            .is_empty()
    );
    // No model was asked anything about it.
    assert!(w.model_requests().is_empty());
}

// ---- spec 0077: the bot's replies are recorded and deleted when the asker is erased -------------

async fn reply_nodes(t: &T) -> Vec<Node> {
    let sys = t.sys();
    let view = t.rt.graph.view(&sys, &ko_store::Ref::main()).await.unwrap();
    view.nodes_of_type(&TypeName::new("SlackReply"))
        .await
        .unwrap()
        .into_iter()
        .map(|n| (*n).clone())
        .collect()
}

fn recorded(nodes: &[Node]) -> Vec<(String, String, Value)> {
    let mut v: Vec<_> = nodes
        .iter()
        .map(|n| {
            let r = &n.props["reply"];
            (
                r["channel"].as_str().unwrap().to_owned(),
                r["ts"].as_str().unwrap().to_owned(),
                r["person"].clone(),
            )
        })
        .collect();
    v.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    v
}

/// Ann asks in a channel and in a direct message, Ben asks in a channel.
async fn three_questions(w: &World) -> (T, PersonId, PersonId) {
    let (t, ann, ben) = acme(w, false).await;
    w.cite("January");
    w.event(app_mention(
        "Ev1",
        "UANN",
        "<@UBOT> When does Acme renew? ZQX-Q-1",
        "1700000001.000100",
        None,
    ))
    .await;
    w.event(dm(
        "Ev2",
        "UANN",
        "When does Acme renew? ZQX-Q-2",
        "1700000002.000100",
        None,
    ))
    .await;
    w.event(app_mention(
        "Ev3",
        "UBEN",
        "<@UBOT> When does Acme renew? KEPT-Q-3",
        "1700000003.000100",
        None,
    ))
    .await;
    (t, ann, ben)
}

#[tokio::test]
async fn the_bots_replies_are_recorded_with_their_ids() {
    let w = World::new().await;
    let (t, ann, ben) = three_questions(&w).await;
    // Each acknowledgement became the answer in place, so the ts of the post is the reply.
    let mut posted: Vec<(String, String)> = w
        .slack
        .updates()
        .iter()
        .map(|c| {
            (
                c.body["channel"].as_str().unwrap().to_owned(),
                c.body["ts"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    posted.sort();
    let nodes = reply_nodes(&t).await;
    let got = recorded(&nodes);
    assert_eq!(got.len(), 3, "{got:?}");
    let mut want: Vec<(String, String)> = got.iter().map(|g| (g.0.clone(), g.1.clone())).collect();
    want.sort();
    assert_eq!(want, posted, "channel and ts of each post");
    let by = |p: PersonId| got.iter().filter(|g| g.2 == json!(p)).count();
    assert_eq!((by(ann), by(ben)), (2, 1));
    // Ids only: no question, answer or token, and a member cannot read them.
    for n in &nodes {
        let text = format!("{n:?}");
        for word in ["ZQX", "KEPT", "Acme", "January", "Here you go"] {
            assert!(!text.contains(word), "{word} in {text}");
        }
        assert!(n.labels.contains(&Label::new("internal").unwrap()));
        assert!(
            n.props.values().all(|v| !v.is_string()),
            "no top-level string"
        );
    }
    let member =
        t.rt.graph
            .view(&t.ctx(Actor::Person(ann)), &ko_store::Ref::main())
            .await
            .unwrap();
    assert!(member.node(nodes[0].id).await.unwrap().is_none());
}

#[tokio::test]
async fn erasing_a_person_deletes_the_bots_replies_to_them_in_slack() {
    let w = World::new().await;
    let (t, ann, _ben) = three_questions(&w).await;
    let before = recorded(&reply_nodes(&t).await);
    let ctx = t.ctx(Actor::Person(t.admin));
    let out = w
        .surface
        .erase_replies(&t.rt, &ctx, ann, w.clock.now())
        .await
        .unwrap();
    assert_eq!((out.deleted, out.pending, out.failed), (2, 0, 0));
    let deletes = w.slack.of("chat.delete");
    assert_eq!(deletes.len(), 2);
    for d in &deletes {
        assert_eq!(d.auth, format!("Bearer {BOT_TOKEN}"));
    }
    let mut asked: Vec<(String, String)> = deletes
        .iter()
        .map(|d| {
            (
                d.body["channel"].as_str().unwrap().to_owned(),
                d.body["ts"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    asked.sort();
    let mut mine: Vec<(String, String)> = before
        .iter()
        .filter(|b| b.2 == json!(ann))
        .map(|b| (b.0.clone(), b.1.clone()))
        .collect();
    mine.sort();
    assert_eq!(asked, mine, "exactly Ann's replies, by their recorded ids");
    // Ben's reply is still recorded and was not touched.
    let left = recorded(&reply_nodes(&t).await);
    assert_eq!(left.len(), 1);
    assert_ne!(left[0].2, json!(ann));
    // Again: nothing more to delete, nothing claimed.
    let again = w
        .surface
        .erase_replies(&t.rt, &ctx, ann, w.clock.now())
        .await
        .unwrap();
    assert_eq!(again, ko_slack::SlackReplies::default());
    assert_eq!(w.slack.of("chat.delete").len(), 2);
    // Another tenant's person has nothing here.
    let other = w.tenant("rival", "T2").await;
    let none = w
        .surface
        .erase_replies(
            &other.rt,
            &other.ctx(Actor::Person(other.admin)),
            ann,
            w.clock.now(),
        )
        .await
        .unwrap();
    assert_eq!(none, ko_slack::SlackReplies::default());
    // Only admins may.
    let denied = w
        .surface
        .erase_replies(&t.rt, &t.ctx(Actor::Person(ann)), ann, w.clock.now())
        .await;
    assert!(denied.is_err());
}

#[tokio::test]
async fn a_reply_already_gone_counts_as_deleted() {
    let w = World::new().await;
    let (t, ann, _) = three_questions(&w).await;
    *w.slack.fail_delete.lock().unwrap() = Some("message_not_found".to_owned());
    let out = w
        .surface
        .erase_replies(&t.rt, &t.ctx(Actor::Person(t.admin)), ann, w.clock.now())
        .await
        .unwrap();
    assert_eq!((out.deleted, out.pending, out.failed), (2, 0, 0));
    assert_eq!(reply_nodes(&t).await.len(), 1);
}

#[tokio::test]
async fn a_reply_slack_refuses_to_delete_is_reported_pending_and_retried() {
    let w = World::new().await;
    let (t, ann, _) = three_questions(&w).await;
    let ctx = t.ctx(Actor::Person(t.admin));
    *w.slack.fail_delete.lock().unwrap() = Some("ratelimited".to_owned());
    let out = w
        .surface
        .erase_replies(&t.rt, &ctx, ann, w.clock.now())
        .await
        .unwrap();
    assert_eq!(
        (out.deleted, out.pending, out.failed),
        (0, 2, 0),
        "not claimed"
    );
    // Still recorded, with the attempt and Slack's code, and nothing else.
    let nodes = reply_nodes(&t).await;
    assert_eq!(nodes.len(), 3);
    let refused: Vec<_> = nodes
        .iter()
        .filter(|n| n.props["reply"]["attempts"] == json!(1))
        .collect();
    assert_eq!(refused.len(), 2);
    assert!(
        refused
            .iter()
            .all(|n| n.props["reply"]["last_error"] == json!("ratelimited"))
    );

    // The automatic retry, while Slack still refuses: still pending, attempts rise.
    let r = w.surface.retry_pending_deletions(w.clock.now()).await;
    assert_eq!(
        r,
        vec![(
            t.id,
            ko_slack::SlackReplies {
                deleted: 0,
                pending: 2,
                failed: 0
            }
        )]
    );
    // Slack recovers: the retry deletes them and nobody else's.
    *w.slack.fail_delete.lock().unwrap() = None;
    let calls_before = w.slack.of("chat.delete").len();
    let r = w.surface.retry_pending_deletions(w.clock.now()).await;
    assert_eq!(
        r,
        vec![(
            t.id,
            ko_slack::SlackReplies {
                deleted: 2,
                pending: 0,
                failed: 0
            }
        )]
    );
    assert_eq!(w.slack.of("chat.delete").len(), calls_before + 2);
    assert_eq!(
        reply_nodes(&t).await.len(),
        1,
        "Ben's reply was never tried"
    );
    assert!(
        w.surface
            .retry_pending_deletions(w.clock.now())
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn a_reply_refused_again_and_again_is_failed_until_an_admin_retries() {
    let w = World::new().await;
    let (t, ann, _) = three_questions(&w).await;
    let ctx = t.ctx(Actor::Person(t.admin));
    *w.slack.fail_delete.lock().unwrap() = Some("missing_scope".to_owned());
    let mut last = ko_slack::SlackReplies::default();
    for _ in 0..5 {
        last = w
            .surface
            .erase_replies(&t.rt, &ctx, ann, w.clock.now())
            .await
            .unwrap();
    }
    assert_eq!((last.deleted, last.pending, last.failed), (0, 0, 2));
    // The automatic retry leaves failed ones alone; the admin's retry does not.
    let calls = w.slack.of("chat.delete").len();
    assert!(
        w.surface
            .retry_pending_deletions(w.clock.now())
            .await
            .is_empty()
    );
    assert_eq!(w.slack.of("chat.delete").len(), calls);
    *w.slack.fail_delete.lock().unwrap() = None;
    let r = w
        .surface
        .retry_deletions(&t.rt, &ctx, w.clock.now())
        .await
        .unwrap();
    assert_eq!((r.deleted, r.pending, r.failed), (2, 0, 0));
}
