#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Documents listed by the answer they came from, the document fields of every list row, and a
//! version on every save and restore (spec 0211).

mod common;

use axum::http::StatusCode;
use common::*;
use ko_kernel::PersonId;
use serde_json::{Value, json};

const BOUNDARY: &str = "----ko-test-boundary";

async fn world() -> (World, Fixture, (PersonId, String), (PersonId, String)) {
    let w = World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let bea = w.member(&f, "Bea", None, &["member"]).await;
    let cy = w.member(&f, "Cy", None, &["member"]).await;
    (w, f, bea, cy)
}

fn id_of(r: &Resp) -> String {
    r.json()["id"].as_str().unwrap().to_owned()
}

fn doc(name: &str, kind: &str, text: &str, placement: &str) -> Value {
    json!({ "name": name, "kind": kind, "text": text, "placement": placement })
}

async fn save(w: &World, token: &str, id: &str, text: &str, base: u32) -> Resp {
    w.put(
        &format!("/v1/files/{id}/text"),
        token,
        json!({ "text": text, "base_version": base }),
    )
    .await
}

async fn upload(w: &World, token: &str, name: &str, mime: &str, bytes: &[u8]) -> Resp {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\ncompany\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    w.post_bytes(
        "/v1/files",
        token,
        &format!("multipart/form-data; boundary={BOUNDARY}"),
        body,
    )
    .await
}

/// A thread of `token`'s with one answered turn; returns the thread and the turn.
async fn answered_thread(w: &World, token: &str, title: &str) -> (String, String) {
    let thread = id_of(
        &w.post("/v1/threads", token, json!({ "title": title }))
            .await,
    );
    let r = w
        .post(
            &format!("/v1/threads/{thread}/ask"),
            token,
            json!({ "message": "Draft a plan" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let t = w.get(&format!("/v1/threads/{thread}"), token).await.json();
    let turn = t["turns"][0]["id"].as_str().unwrap().to_owned();
    (thread, turn)
}

async fn from_chat(
    w: &World,
    token: &str,
    name: &str,
    placement: &str,
    origin: &(String, String),
) -> String {
    let mut body = doc(name, "markdown", "From a chat.", placement);
    body["origin"] = json!({ "thread": origin.0, "message": origin.1 });
    let r = w.post("/v1/files/documents", token, body).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    id_of(&r)
}

fn ids(r: &Resp) -> Vec<String> {
    r.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn documents_are_listed_by_the_answer_they_came_from_and_only_for_readers_of_the_thread() {
    let (w, _, (_, bea), (cy_id, cy)) = world().await;
    let one = answered_thread(&w, &bea, "First chat").await;
    let two = answered_thread(&w, &bea, "Second chat").await;
    let a = from_chat(&w, &bea, "a.md", "company", &one).await;
    let b = from_chat(&w, &bea, "b.md", "company", &one).await;
    let c = from_chat(&w, &bea, "c.md", "company", &two).await;
    let mine = from_chat(&w, &bea, "mine.md", "personal", &one).await;
    let plain = id_of(
        &w.post(
            "/v1/files/documents",
            &bea,
            doc("plain.md", "markdown", "x", "company"),
        )
        .await,
    );

    let list = |token: &str, q: &str| {
        let path = format!("/v1/files?{q}");
        let token = token.to_owned();
        let w = &w;
        async move { w.get(&path, &token).await }
    };
    let r = list(&bea, &format!("origin_thread={}", one.0)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let mut got = ids(&r);
    got.sort();
    let mut want = vec![a.clone(), b.clone(), mine.clone()];
    want.sort();
    assert_eq!(got, want);
    assert_eq!(r.json()["total"], 3);
    for item in r.json()["items"].as_array().unwrap() {
        assert_eq!(item["origin"], json!({ "thread": one.0, "message": one.1 }));
        assert_eq!(item["kind"], "markdown");
        assert_eq!(item["version"], 1);
        assert_eq!(item["editable"], true);
    }
    let r = list(&bea, &format!("origin_thread={}", two.0)).await;
    assert_eq!(ids(&r), std::slice::from_ref(&c));

    // It combines with the other filters and with paging.
    let r = list(
        &bea,
        &format!("origin_thread={}&placement=company&limit=1", one.0),
    )
    .await;
    assert_eq!(r.json()["total"], 2);
    assert_eq!(ids(&r).len(), 1);
    let cursor = r.json()["next_cursor"].as_str().unwrap().to_owned();
    let r2 = list(
        &bea,
        &format!(
            "origin_thread={}&placement=company&limit=1&cursor={cursor}",
            one.0
        ),
    )
    .await;
    assert_eq!(ids(&r2).len(), 1);
    assert_ne!(ids(&r), ids(&r2));
    assert_eq!(r2.json()["next_cursor"], Value::Null);
    let r = list(&bea, &format!("origin_thread={}&q=a.md&in=name", one.0)).await;
    assert_eq!(ids(&r), std::slice::from_ref(&a));

    // Cy reads the company's documents but not Bea's thread: nothing for it, exactly as for a
    // thread that does not exist, and no id of it anywhere in the answer.
    let asked = list(&cy, &format!("origin_thread={}", one.0)).await;
    let unknown = list(&cy, "origin_thread=00000000-0000-7000-8000-000000000000").await;
    assert_eq!(asked.status, StatusCode::OK);
    assert_eq!(asked.json(), unknown.json());
    assert_eq!(asked.json()["total"], 0);
    assert!(!asked.text().contains(&one.0));
    let plain_list = list(&cy, "placement=company").await;
    let rows = plain_list.json();
    let row = rows["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == json!(a))
        .unwrap()
        .clone();
    assert_eq!(row["origin"], Value::Null);
    assert_eq!(row["editable"], false);
    assert!(!plain_list.text().contains(&one.0));
    assert!(ids(&plain_list).contains(&plain));

    // Bea shares the thread with Cy as a viewer: now it is his too.
    let r = w
        .send(
            axum::http::Method::PUT,
            &format!("/v1/threads/{}/people/{cy_id}", one.0),
            Some(&bea),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = list(&cy, &format!("origin_thread={}", one.0)).await;
    let mut got = ids(&r);
    got.sort();
    let mut want = vec![a, b];
    want.sort();
    assert_eq!(
        got, want,
        "his own view: the company's two, not Bea's personal one"
    );

    // A malformed id is a 400, an empty one is no filter.
    assert_eq!(
        list(&bea, "origin_thread=nope").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(list(&bea, "origin_thread=").await.json()["total"], 5);
}

#[tokio::test]
async fn every_list_row_carries_the_document_fields_of_the_item() {
    let (w, _, (_, bea), (_, cy)) = world().await;
    let origin = answered_thread(&w, &bea, "A chat").await;
    let made = from_chat(&w, &bea, "made.md", "company", &origin).await;
    save(&w, &bea, &made, "made, edited", 1).await;
    let table = id_of(
        &w.post(
            "/v1/files/documents",
            &bea,
            doc("rows.csv", "table", "a,b\n1,2\n", "company"),
        )
        .await,
    );
    let md = id_of(&upload(&w, &bea, "notes.md", "text/markdown", b"# Notes\n").await);
    let png = id_of(&upload(&w, &bea, "pic.png", "image/png", b"\x89PNG\r\n\x1a\n").await);

    for token in [&bea, &cy] {
        let list = w.get("/v1/files", token).await;
        assert_eq!(list.status, StatusCode::OK);
        let rows = list.json()["items"].as_array().unwrap().clone();
        assert_eq!(rows.len(), 4);
        for row in &rows {
            let id = row["id"].as_str().unwrap();
            let one = w.get(&format!("/v1/files/{id}"), token).await.json();
            for key in ["kind", "version", "editable", "origin"] {
                assert!(row.get(key).is_some(), "{id} has no {key}");
                assert_eq!(row[key], one[key], "{id}: {key} differs from the item's");
            }
            assert!(row["version"].is_u64());
        }
        let row = |id: &str| rows.iter().find(|r| r["id"] == json!(id)).unwrap().clone();
        assert_eq!(row(&made)["version"], 2);
        assert_eq!(row(&table)["kind"], "table");
        assert_eq!(row(&png)["kind"], Value::Null);
        assert_eq!(row(&png)["editable"], false);
        assert_eq!(row(&md)["kind"], "markdown");
        let mine = token == &bea;
        assert_eq!(row(&made)["editable"], mine);
        assert_eq!(row(&made)["origin"].is_object(), mine);
    }
    // Search rows carry them too, with the match.
    let r = w.get("/v1/files?q=rows&in=name", &bea).await;
    let row = &r.json()["items"][0];
    assert_eq!(
        (&row["kind"], &row["version"]),
        (&json!("table"), &json!(1))
    );
    assert_eq!(row["match"]["in"], "name");
}

#[tokio::test]
async fn a_save_a_restore_and_a_create_always_say_which_version_they_made() {
    let (w, _, (_, bea), _) = world().await;
    let r = w
        .post(
            "/v1/files/documents",
            &bea,
            doc("plan.md", "markdown", "one", "company"),
        )
        .await;
    assert_eq!(
        (r.status, &r.json()["version"]),
        (StatusCode::CREATED, &json!(1))
    );
    let id = id_of(&r);

    // Every kind of save: a plain one, one with a note, one over the same text, a restore, an
    // upload edited for the first time, and a save on top of a conflict.
    let r = save(&w, &bea, &id, "two", 1).await;
    assert_eq!(
        (r.status, &r.json()["version"]),
        (StatusCode::OK, &json!(2))
    );
    let r = w
        .put(
            &format!("/v1/files/{id}/text"),
            &bea,
            json!({ "text": "three", "base_version": 2, "note": "n" }),
        )
        .await;
    assert_eq!(r.json()["version"], 3);
    let r = save(&w, &bea, &id, "three", 3).await;
    assert_eq!(r.json()["version"], 4);
    let r = w
        .post(
            &format!("/v1/files/{id}/versions/1/restore"),
            &bea,
            json!({ "base_version": 4 }),
        )
        .await;
    assert_eq!(
        (r.status, &r.json()["version"]),
        (StatusCode::OK, &json!(5))
    );
    let r = save(&w, &bea, &id, "stale", 2).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["current"], 5);
    let r = save(&w, &bea, &id, "on top", 5).await;
    assert_eq!(r.json()["version"], 6);

    let up = id_of(&upload(&w, &bea, "notes.md", "text/markdown", b"# Notes\n").await);
    let r = save(&w, &bea, &up, "# Notes\n\nEdited.", 1).await;
    assert_eq!(
        (r.status, &r.json()["version"]),
        (StatusCode::OK, &json!(2))
    );
    let r = w
        .post(
            &format!("/v1/files/{up}/versions/1/restore"),
            &bea,
            json!({ "base_version": 2 }),
        )
        .await;
    assert_eq!(
        (r.status, &r.json()["version"]),
        (StatusCode::OK, &json!(3))
    );
    // The number is the one the item now has.
    let got = w.get(&format!("/v1/files/{up}"), &bea).await.json();
    assert_eq!(got["version"], 3);
}

// ---------------------------------------------------------------- the scripted server's blocks

#[path = "../examples/ko-server-scripted/blocks.rs"]
mod blocks;

/// The scripted model of the example for the trigger questions, and the default model for the rest.
fn script_blocks(req: &ko_models::ChatRequest) -> Option<Result<Value, String>> {
    let text: String = req
        .messages
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("\n");
    match req.purpose {
        ko_models::Purpose::Router => {
            let q = text
                .lines()
                .find_map(|l| l.strip_prefix("Question: "))
                .unwrap_or_default()
                .to_owned();
            blocks::router(&q).map(Ok)
        }
        ko_models::Purpose::Answer => blocks::answer(&text).map(Ok),
        _ => None,
    }
}

async fn blocks_world(with_blocks: bool) -> (World, String) {
    let w = World::with_options(WorldOptions {
        vault: true,
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let (ann_id, ann) = w.member(&f, "Ann", None, &["member"]).await;
    for (text, predicate, object) in [
        ("Acme renews every January.", "renewal", "January"),
        ("Acme rebate is three percent.", "rebate", "3 percent"),
        (
            "Acme onboarding takes six weeks.",
            "onboarding_duration",
            "six weeks",
        ),
        (
            "Acme visitor parking is behind building two.",
            "visitor_parking",
            "behind building two",
        ),
    ] {
        w.tenant_claim(&f, ann_id, text, claim(predicate, object, text))
            .await;
    }
    if with_blocks {
        blocks::seed(&w, &f, ann_id).await;
    }
    *w.hook.lock().unwrap() = Some(Box::new(script_blocks));
    (w, ann)
}

/// The `answer` event of asking `question` in a new thread.
async fn asked(w: &World, token: &str, question: &str) -> Value {
    let t = id_of(&w.post("/v1/threads", token, json!({ "title": "t" })).await);
    let r = w
        .post(
            &format!("/v1/threads/{t}/ask"),
            token,
            json!({ "message": question }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // A question the router did not take as one has no answer event: `null`.
    parse_sse(&r.text())
        .into_iter()
        .find(|(e, _)| e == "answer")
        .map_or(Value::Null, |(_, a)| a)
}

/// The `ko:` fences of an answer, as (kind, body), and the Markdown outside them.
fn fences(text: &str) -> (Vec<(String, Value)>, String) {
    let mut blocks = Vec::new();
    let mut md = String::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if let Some(kind) = line.strip_prefix("```ko:") {
            let mut body = String::new();
            for l in lines.by_ref() {
                if l.trim() == "```" {
                    break;
                }
                body.push_str(l);
            }
            blocks.push((kind.to_owned(), serde_json::from_str(&body).unwrap()));
        } else {
            md.push_str(line);
            md.push('\n');
        }
    }
    (blocks, md)
}

/// The statement that citation `n` of the answer stands for.
fn cited(answer: &Value, n: &Value) -> String {
    answer["citations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["index"] == *n)
        .unwrap_or_else(|| panic!("no citation {n}"))["statement"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Every number in `cells` is in the statements the row cites (the rule the server enforced).
fn cites_say(answer: &Value, cite: &Value, numbers: &[&str]) {
    let said: String = cite
        .as_array()
        .unwrap()
        .iter()
        .map(|n| cited(answer, n))
        .collect::<Vec<_>>()
        .join(" ")
        .replace(',', "");
    for n in numbers {
        assert!(said.contains(n), "{n} is not in {said:?}");
    }
}

#[tokio::test]
async fn the_scripted_questions_get_the_blocks_the_servers_own_check_keeps() {
    let (w, ann) = blocks_world(true).await;
    let table = asked(&w, &ann, blocks::TABLE_Q).await;
    let text = table["text"].as_str().unwrap();
    let (found, md) = fences(text);
    assert_eq!(found.len(), 1, "{text}");
    assert_eq!(
        (found[0].0.as_str(), &found[0].1["id"]),
        ("table", &json!("b1"))
    );
    let rows = found[0].1["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for (row, price) in rows.iter().zip(["900", "2100", "4800"]) {
        assert_eq!(row["cells"]["price"].to_string(), price);
        cites_say(&table, &row["cite"], &[price]);
    }
    assert!(md.starts_with("Northwind has three plans"), "{md}");

    for (q, kind, values) in [
        (blocks::BAR_Q, "bar", vec![120, 180, 150, 210]),
        (blocks::PIE_Q, "pie", vec![45, 35, 20]),
    ] {
        let a = asked(&w, &ann, q).await;
        let (found, _) = fences(a["text"].as_str().unwrap());
        assert_eq!(found.len(), 1, "{q}");
        let chart = &found[0].1;
        assert_eq!(
            (found[0].0.as_str(), chart["kind"].as_str()),
            ("chart", Some(kind))
        );
        let series = &chart["series"][0];
        let got: Vec<i64> = series["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap())
            .collect();
        assert_eq!(got, values);
        assert_eq!(chart["x"]["values"].as_array().unwrap().len(), values.len());
        let said: Vec<String> = values.iter().map(ToString::to_string).collect();
        cites_say(
            &a,
            &series["cite"],
            &said.iter().map(String::as_str).collect::<Vec<_>>(),
        );
    }

    let a = asked(&w, &ann, blocks::FIGURES_Q).await;
    let (found, _) = fences(a["text"].as_str().unwrap());
    assert_eq!((found.len(), found[0].0.as_str()), (1, "figures"));
    let items = found[0].1["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    for (item, number) in items.iter().zip(["340", "112", "3"]) {
        cites_say(&a, &item["cite"], &[number]);
    }

    let a = asked(&w, &ann, blocks::STEPS_Q).await;
    let (found, _) = fences(a["text"].as_str().unwrap());
    assert_eq!((found.len(), found[0].0.as_str()), (1, "steps"));
    assert_eq!(found[0].1["items"].as_array().unwrap().len(), 3);
    assert_eq!(found[0].1["id"], "b1");
}

#[tokio::test]
async fn a_block_with_an_invented_number_is_removed_and_a_third_block_becomes_markdown() {
    let (w, ann) = blocks_world(true).await;
    // The chart states 999 and no cited statement has it: the server leaves the sentence only.
    let a = asked(&w, &ann, blocks::INVENTED_Q).await;
    let text = a["text"].as_str().unwrap();
    assert!(!text.contains("```") && !text.contains("999"), "{text}");
    assert!(
        text.starts_with("Northwind bookings were 120 in Q1"),
        "{text}"
    );
    assert!(a["citations"].as_array().unwrap().len() >= 2);

    // Three valid blocks: the first two stay (ids b1 and b2), the steps become a list.
    let a = asked(&w, &ann, blocks::THIRD_Q).await;
    let text = a["text"].as_str().unwrap();
    let (found, md) = fences(text);
    assert_eq!(
        found
            .iter()
            .map(|(k, b)| (k.as_str(), b["id"].as_str().unwrap()))
            .collect::<Vec<_>>(),
        [("table", "b1"), ("figures", "b2")]
    );
    assert!(md.contains("1. **Kickoff call**: Week 1 ["), "{md}");
    assert!(md.contains("3. **Training session**: Week 4 ["), "{md}");
    // Every mark in the Markdown is a citation of the answer.
    let n = a["citations"].as_array().unwrap().len();
    assert!(n >= 8, "{n} citations");
}

#[tokio::test]
async fn every_other_scripted_answer_is_what_it_was_with_the_statements_saved() {
    let (with, a_token) = blocks_world(true).await;
    let (without, b_token) = blocks_world(false).await;
    // Said to the router by the browser tests, never answered: not one of the trigger questions.
    assert!(blocks::router("I run renewals, keep answers short").is_none());
    for q in [
        "When does Acme renew?",
        "What is the Acme rebate?",
        "What is Acme's renewal month?",
        "What are the payment terms?",
        "What are the renewal payment terms?",
        "What discount does Acme receive?",
        "How long does Acme onboarding take?",
        "Where is Acme visitor parking?",
    ] {
        assert!(blocks::router(q).is_none(), "{q}");
        let (x, y) = (
            asked(&with, &a_token, q).await,
            asked(&without, &b_token, q).await,
        );
        let statements = |a: &Value| {
            a["citations"].as_array().map(|cs| {
                cs.iter()
                    .map(|c| c["statement"].clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(x["text"], y["text"], "{q}");
        assert_eq!(statements(&x), statements(&y), "{q}");
        assert_eq!(x["open_conflicts"], y["open_conflicts"], "{q}");
    }
    // And no conflict was opened by the new statements.
    for (w, t) in [(&with, &a_token), (&without, &b_token)] {
        let c = w.get("/v1/conflicts", t).await;
        assert_eq!(c.status, StatusCode::OK, "{}", c.text());
    }
}
