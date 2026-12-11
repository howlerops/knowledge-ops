//! Spec 0206: answers can carry typed blocks. Offline: the model is scripted, and its reply is
//! built from the numbers the prompt gave each statement, so the tests do not depend on ranking.

#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_answer::{
    AnswerConfig, AnswerEngine, AskContext, BLOCKS_VOICE, Block, CollectSteps, PriorTurn, Segment,
    VOICE, check_voice, parse_blocks,
};
use ko_models::{ModelError, ModelSet, Purpose};
use serde_json::{Value, json};

/// The number the prompt gave the statement containing `needle`.
fn num(prompt: &str, needle: &str) -> usize {
    prompt
        .lines()
        .find(|l| l.starts_with('[') && l.contains(needle))
        .and_then(|l| l[1..l.find(']').unwrap()].parse().ok())
        .unwrap_or_else(|| panic!("no statement with {needle:?} in:\n{prompt}"))
}

/// A tenant with three claims; the model's reply is `reply(prompt)`.
async fn tenant(reply: impl Fn(&str) -> Value + Send + Sync + 'static) -> (T, ko_kernel::PersonId) {
    let t = T::with_handler(move |req| match req.purpose {
        Purpose::Router => json_reply(router_reply("Got it.", &["Acme", "Beta"])),
        Purpose::Answer => json_reply(reply(&req.messages[0].content)),
        _ => Err(ModelError::Scripted("unexpected purpose".into())),
    })
    .await;
    let acme = t.node("Competitor", "Acme").await;
    let beta = t.node("Competitor", "Beta").await;
    t.claim(acme, "Acme costs about $900 a month", 0.9, &[], &[])
        .await;
    t.claim(beta, "Beta costs about $700 a month", 0.9, &[], &[])
        .await;
    t.claim(acme, "Acme takes 45 days to implement", 0.9, &[], &[])
        .await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    (t, grace)
}

fn fence(kind: &str, body: Value) -> String {
    format!("```ko:{kind}\n{body}\n```")
}

fn composed(answer: String, prompt: &str) -> Value {
    json!({
        "answerable": true, "answer": answer, "confidence": 0.9,
        "used": [num(prompt, "Acme costs"), num(prompt, "Beta costs"), num(prompt, "45 days")],
    })
}

fn table_block(prompt: &str) -> Value {
    json!({"v":1,"type":"table","title":"Monthly price",
        "columns":[{"key":"name","label":"Rival","kind":"text"},
                   {"key":"price","label":"Price","kind":"money","unit":"USD"}],
        "rows":[{"cells":{"name":"Beta","price":700},"cite":[num(prompt, "Beta costs")]},
                {"cells":{"name":"Acme","price":900},"cite":[num(prompt, "Acme costs")]}]})
}

#[tokio::test]
async fn a_table_survives_with_a_server_id_and_its_cites_renumbered_with_the_text() {
    let (t, grace) = tenant(|p| {
        let text = format!(
            "Acme costs more than Beta [{}].\n\n{}\n",
            num(p, "Acme costs"),
            fence("table", table_block(p))
        );
        composed(text, p)
    })
    .await;
    let (out, _) = t.ask(&t.ctx(grace), "Compare Acme and Beta").await;
    let a = answered(out.unwrap());
    // The sentence cites Acme first (1); the table then cites Beta (2) and Acme (1).
    let segs = parse_blocks(&a.text);
    let [Segment::Markdown(lead), Segment::Block(Block::Table(table))] = &segs[..] else {
        panic!("{segs:?}\n{}", a.text);
    };
    assert_eq!(lead.trim(), "Acme costs more than Beta [1].");
    assert_eq!(table.id, "b1");
    assert_eq!(table.rows[0].cite, [2]);
    assert_eq!(table.rows[1].cite, [1]);
    assert_eq!(a.citations.len(), 3);
    assert!(a.citations[0].statement.contains("Acme costs"));
    assert!(a.citations[1].statement.contains("Beta costs"));
    // The block is a unit: no voice measure counts its JSON, and it is valid.
    let r = check_voice(&a.text);
    assert!(r.well_formed(), "{r:?}");
    assert_eq!((r.blocks, r.block_first, r.words), (1, false, 5));
}

#[tokio::test]
async fn one_example_of_each_block_type_goes_through() {
    let (t, grace) = tenant(|p| {
        let a = num(p, "Acme costs");
        let b = num(p, "Beta costs");
        let c = num(p, "45 days");
        let chart = json!({"v":1,"type":"chart","kind":"bar","title":"Monthly price",
            "x":{"label":"Rival","values":["Acme","Beta"]},
            "series":[{"name":"Price","unit":"USD","values":[900,700],"cite":[a,b]}]});
        let figures = json!({"v":1,"type":"figures","items":[
            {"label":"Acme price","value":"$900","unit":"a month","cite":[a]},
            {"label":"Implementation","value":"45 days","cite":[c]}]});
        let steps = json!({"v":1,"type":"steps","items":[
            {"title":"Sign up","cite":[]},
            {"title":"Wait 45 days","detail":"Implementation","cite":[c]}]});
        let all = format!(
            "Prices and timing.\n\n{}\n\n{}\n\n{}\n",
            fence("chart", chart),
            fence("figures", figures),
            fence("steps", steps)
        );
        composed(all, p)
    })
    .await;
    let (out, _) = t.ask(&t.ctx(grace), "Show it all").await;
    let a = answered(out.unwrap());
    let blocks: Vec<Block> = parse_blocks(&a.text)
        .into_iter()
        .filter_map(|s| match s {
            Segment::Block(b) => Some(b),
            _ => None,
        })
        .collect();
    // Two blocks at most: the third (steps) is its Markdown fallback.
    assert_eq!(
        blocks
            .iter()
            .map(|b| (b.type_name(), b.id()))
            .collect::<Vec<_>>(),
        [("chart", "b1"), ("figures", "b2")]
    );
    assert!(a.text.contains("1. **Sign up**"), "{}", a.text);
    assert!(
        a.text.contains("2. **Wait 45 days**: Implementation [3]"),
        "{}",
        a.text
    );
}

#[tokio::test]
async fn an_invalid_block_is_replaced_or_removed_never_passed_on() {
    for (name, body, expect_fallback) in [
        (
            "computed figure",
            json!({"v":1,"type":"chart","kind":"bar","x":{"values":["Total"]},
                "series":[{"name":"Price","values":[1600],"cite":[1,2]}]}),
            false,
        ),
        (
            "html",
            json!({"v":1,"type":"figures","items":[
                {"label":"<script>x</script>","value":"Net 30","cite":[1]}]}),
            false,
        ),
        (
            "no cite",
            json!({"v":1,"type":"figures","items":[{"label":"Acme","value":"$900","cite":[]}]}),
            false,
        ),
    ] {
        let (t, grace) = tenant(move |p| {
            // The block's cite numbers are the prompt's; fill the chart's.
            let mut b = body.clone();
            if b["type"] == "chart" {
                b["series"][0]["cite"] = json!([num(p, "Acme costs"), num(p, "Beta costs")]);
            }
            if b["type"] == "figures" && !b["items"][0]["cite"].as_array().unwrap().is_empty() {
                b["items"][0]["cite"] = json!([num(p, "Acme costs")]);
            }
            let kind = b["type"].as_str().unwrap().to_owned();
            composed(
                format!(
                    "Acme costs $900 [{}].\n\n{}\n",
                    num(p, "Acme costs"),
                    fence(&kind, b)
                ),
                p,
            )
        })
        .await;
        let (out, _) = t.ask(&t.ctx(grace), "How much is Acme?").await;
        let a = answered(out.unwrap());
        assert!(
            !a.text.contains("ko:") && !a.text.contains("<script"),
            "{name}: {}",
            a.text
        );
        assert_eq!(
            a.text.contains('|') || a.text.contains("- **"),
            expect_fallback,
            "{name}"
        );
        assert_eq!(a.text.trim(), "Acme costs $900 [1].", "{name}");
    }
}

#[tokio::test]
async fn a_block_over_a_limit_comes_back_as_markdown() {
    let (t, grace) = tenant(|p| {
        let columns: Vec<Value> = (0..9)
            .map(|i| json!({"key": format!("c{i}"), "label": format!("C{i}"), "kind": "text"}))
            .collect();
        let body = json!({"v":1,"type":"table","columns":columns,
            "rows":[{"cells":{"c0":"Acme","c8":"Beta"},"cite":[]}]});
        composed(format!("Two rivals.\n\n{}\n", fence("table", body)), p)
    })
    .await;
    let (out, _) = t.ask(&t.ctx(grace), "List the rivals").await;
    let a = answered(out.unwrap());
    assert!(!a.text.contains("ko:"), "{}", a.text);
    assert!(a.text.contains("| C0 | C1 |"), "{}", a.text);
    assert!(
        a.text
            .contains("| Acme | - | - | - | - | - | - | - | Beta |"),
        "{}",
        a.text
    );
}

#[tokio::test]
async fn the_prompt_teaches_blocks_when_on_and_says_nothing_when_off() {
    let (t, grace) = tenant(|p| composed("Acme costs $900 [1].".into(), p)).await;
    t.ask(&t.ctx(grace), "How much is Acme?").await.0.unwrap();
    let system = t.requests_for(Purpose::Answer)[0].system.clone().unwrap();
    assert!(system.ends_with(BLOCKS_VOICE) && system.contains(VOICE));
    for rule in [
        "three or more rows or columns",
        "a series over time",
        "a ranking of",
        "shares of a whole",
        "one to four headline numbers",
        "a procedure of three or more steps",
        "At most two blocks",
        "One sentence of answer always comes first",
        "replaces the list or table it would repeat",
        "A small comparison stays a Markdown table",
        "```ko:table",
        "```ko:chart",
        "```ko:figures",
        "```ko:steps",
        "unchanged from the numbered statements",
    ] {
        assert!(
            BLOCKS_VOICE.contains(rule),
            "the blocks rule lacks {rule:?}"
        );
    }
    // Each example in the prompt is itself a valid block.
    let segs = parse_blocks(BLOCKS_VOICE);
    let kinds: Vec<&str> = segs
        .iter()
        .filter_map(|s| match s {
            Segment::Block(b) => Some(b.type_name()),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["table", "chart", "figures", "steps"], "{segs:?}");

    // Off: no mention, and a fence that still appears is turned into Markdown.
    let (t, grace) = tenant(|p| {
        composed(
            format!("Two rivals.\n\n{}\n", fence("table", table_block(p))),
            p,
        )
    })
    .await;
    let engine = AnswerEngine::new(
        t.graph.clone(),
        ModelSet::offline(t.chat.clone()),
        AnswerConfig {
            blocks: false,
            ..AnswerConfig::default()
        },
    );
    let out = engine
        .ask(
            &t.ctx(grace),
            "Compare Acme and Beta",
            &CollectSteps::new(),
            ts(),
        )
        .await
        .unwrap();
    let a = answered(out);
    let system = t.requests_for(Purpose::Answer)[0].system.clone().unwrap();
    assert!(
        system.ends_with(VOICE),
        "blocks off: the 0204 voice is last"
    );
    assert!(!system.contains("ko:") && !system.contains("Blocks:"));
    assert!(!a.text.contains("ko:"), "{}", a.text);
    assert!(a.text.contains("| Beta | $700 [1] |"), "{}", a.text);
    assert!(a.text.contains("| Acme | $900 [2] |"), "{}", a.text);
    assert!(check_voice(&a.text).well_formed());
}

#[tokio::test]
async fn an_earlier_answer_with_a_block_reaches_the_models_as_markdown() {
    let (t, grace) = tenant(|p| composed("Acme costs $900 [1].".into(), p)).await;
    let earlier = format!(
        "Acme costs more.\n\n{}\n",
        fence(
            "table",
            json!({"v":1,"type":"table","id":"b1",
                "columns":[{"key":"n","label":"Rival","kind":"text"}],
                "rows":[{"cells":{"n":"Acme"},"cite":[]},{"cells":{"n":"Beta"},"cite":[]}]})
        )
    );
    let ctx = AskContext {
        history: vec![PriorTurn {
            question: "Compare".into(),
            answer: earlier,
        }],
        ..AskContext::empty(true)
    };
    t.ask_with(&t.ctx(grace), "And Acme alone?", &ctx)
        .await
        .0
        .unwrap();
    // The system prompts teach the format; what the person's earlier turn carried is what counts.
    let sent: String = t
        .chat
        .requests()
        .iter()
        .flat_map(|r| r.messages.iter().map(|m| m.content.clone()))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        sent.contains("| Rival |"),
        "an earlier table is sent as Markdown"
    );
    assert!(!sent.contains("ko:table") && !sent.contains("\"columns\""));
}

#[tokio::test]
async fn the_check_reads_a_block_as_one_unit() {
    let prose = "Acme costs $900 [1].";
    let body = json!({"v":1,"type":"figures","items":[
        {"label":"Acme","value":"$900","cite":[1]}]});
    let with = format!("{prose}\n\n{}\n", fence("figures", body));
    let r = check_voice(&with);
    let plain = check_voice(prose);
    assert_eq!(
        (r.words, r.longest_paragraph),
        (plain.words, plain.longest_paragraph)
    );
    assert_eq!(r.max_marks_in_a_row, plain.max_marks_in_a_row);
    assert_eq!(r.blocks, 1);
    // A broken block is reported, and one that comes first is noticed.
    let r = check_voice(&format!("```ko:chart\n{{oops\n```\n{prose}"));
    assert!(!r.well_formed() && r.block_first, "{r:?}");
}
