//! The scripted answers with blocks (spec 0211), and the statements they are drawn from.
//!
//! Included by `ko-server-scripted.rs` (the server the browser suite of `apps/ui` runs against)
//! and by `tests/files_origin.rs` (which asks every question below through the real engine and
//! checks what the real `sanitize_blocks` kept). Everything here is about one invented company,
//! Northwind, with words no other scripted question uses (the default model keeps a statement
//! that shares the first three letters of a word of the question, so "month", "payment" and
//! the like are avoided on purpose; `tests/files_origin.rs` compares the old questions), so no
//! existing answer changes: the
//! statements are saved as company knowledge about Northwind, each with a predicate of its own
//! (no conflicts), and only the exact questions below are answered with blocks.
//!
//! The trigger questions and what the app receives for each are listed in the header of
//! `ko-server-scripted.rs` (the UI worker's reference).

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::common::{Fixture, World};

pub const TABLE_Q: &str = "Compare the Northwind plans";
pub const BAR_Q: &str = "Chart Northwind bookings by quarter";
pub const PIE_Q: &str = "Show Northwind volume by region";
pub const FIGURES_Q: &str = "What are Northwind's headline numbers?";
pub const STEPS_Q: &str = "How does the Northwind rollout go?";
pub const INVENTED_Q: &str = "Chart Northwind bookings with a forecast";
pub const THIRD_Q: &str = "Give me the whole Northwind picture";

/// Every trigger question.
pub const QUESTIONS: [&str; 7] = [
    TABLE_Q, BAR_Q, PIE_Q, FIGURES_Q, STEPS_Q, INVENTED_Q, THIRD_Q,
];

/// (predicate, object, statement): each statement has a predicate of its own, so none of them
/// can conflict with another.
const STATEMENTS: [(&str, &str, &str); 16] = [
    (
        "basic_price",
        "$900",
        "Northwind Basic plan is priced at $900 a seat.",
    ),
    (
        "growth_price",
        "$2,100",
        "Northwind Growth plan is priced at $2,100 a seat.",
    ),
    (
        "scale_price",
        "$4,800",
        "Northwind Scale plan is priced at $4,800 a seat.",
    ),
    ("bookings_q1", "120", "Northwind bookings in Q1 were 120."),
    ("bookings_q2", "180", "Northwind bookings in Q2 were 180."),
    ("bookings_q3", "150", "Northwind bookings in Q3 were 150."),
    ("bookings_q4", "210", "Northwind bookings in Q4 were 210."),
    (
        "americas_share",
        "45 percent",
        "Northwind sells 45 percent of its volume in the Americas region.",
    ),
    (
        "europe_share",
        "35 percent",
        "Northwind sells 35 percent of its volume in the Europe region.",
    ),
    (
        "asia_share",
        "20 percent",
        "Northwind sells 20 percent of its volume in the Asia region.",
    ),
    (
        "customer_count",
        "340",
        "Northwind has 340 active customers.",
    ),
    (
        "retention_rate",
        "112 percent",
        "Northwind net retention is 112 percent, up 4 points.",
    ),
    (
        "churn_rate",
        "3 percent",
        "Northwind annual churn is 3 percent.",
    ),
    (
        "rollout_kickoff",
        "week 1",
        "Northwind rollout starts with a kickoff call in week 1.",
    ),
    (
        "rollout_data",
        "week 2",
        "Northwind rollout then connects the data sources in week 2.",
    ),
    (
        "rollout_training",
        "week 4",
        "Northwind rollout ends with a training session in week 4.",
    ),
];

/// Saves the statements as company knowledge about Northwind (a Company entity of its own).
pub async fn seed(w: &World, f: &Fixture, author: ko_kernel::PersonId) {
    for (predicate, object, statement) in STATEMENTS {
        w.tenant_extraction(
            f,
            author,
            statement,
            json!({
                "entities": [{ "ref": "nw", "type": "Company", "name": "Northwind", "props": {} }],
                "claims": [{
                    "subject": "nw", "predicate": predicate, "object_ref": null,
                    "object_value": object, "statement": statement, "kind": "fact", "source": 1
                }],
                "questions": []
            }),
        )
        .await;
    }
}

/// The router's reply to one of the trigger questions: an answer plan that searches for the
/// words of the statements it needs.
pub fn router(message: &str) -> Option<Value> {
    let terms: &[&str] = match message {
        TABLE_Q => &["northwind", "plan"],
        BAR_Q | INVENTED_Q => &["northwind", "bookings"],
        PIE_Q => &["northwind", "region"],
        FIGURES_Q => &["northwind", "customers", "retention", "churn"],
        STEPS_Q => &["northwind", "rollout"],
        THIRD_Q => &[
            "northwind",
            "plan",
            "customers",
            "retention",
            "churn",
            "rollout",
        ],
        _ => return None,
    };
    Some(json!({
        "ack": "Got it.", "plan": "answer", "clarifying_question": null,
        "search_terms": terms, "types": [],
        "standalone_question": message, "intent": "question", "noted": null
    }))
}

/// The statements the composer numbered, from the prompt it was given.
fn numbered(prompt: &str) -> BTreeMap<i64, String> {
    let mut out = BTreeMap::new();
    for line in prompt.lines() {
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some((n, tail)) = rest.split_once("] (") else {
            continue;
        };
        let Ok(n) = n.parse::<i64>() else { continue };
        let Some((_, statement)) = tail.split_once(") ") else {
            continue;
        };
        out.insert(n, statement.to_owned());
    }
    out
}

fn fence(kind: &str, body: Value) -> String {
    format!("```ko:{kind}\n{body}\n```")
}

/// The composer's reply to a trigger question, or `None` when `prompt` is not one (or the
/// statements it needs were not retrieved, in which case the default model answers).
pub fn answer(prompt: &str) -> Option<Value> {
    let question = prompt.lines().find_map(|l| l.strip_prefix("Question: "))?;
    if !QUESTIONS.contains(&question) {
        return None;
    }
    let all = numbered(prompt);
    // The number of the statement that holds `phrase`, and a note that it is used.
    let mut used: Vec<i64> = Vec::new();
    let mut cite = |phrase: &str| -> Option<i64> {
        let n = all
            .iter()
            .find(|(_, s)| s.contains(phrase))
            .map(|(n, _)| *n)?;
        if !used.contains(&n) {
            used.push(n);
        }
        Some(n)
    };
    let text = match question {
        TABLE_Q => table(&mut cite)?,
        BAR_Q => bar(&mut cite, false)?,
        INVENTED_Q => bar(&mut cite, true)?,
        PIE_Q => pie(&mut cite)?,
        FIGURES_Q => figures(&mut cite)?,
        STEPS_Q => steps(&mut cite)?,
        THIRD_Q => {
            // One sentence, then the blocks of the three answers (without their sentences).
            let (t, f, p) = (table(&mut cite)?, figures(&mut cite)?, steps(&mut cite)?);
            let lead = format!(
                "Northwind is priced by plan, has 340 active customers and rolls out in four weeks [{}] [{}] [{}].",
                cite("Basic plan")?,
                cite("active customers")?,
                cite("training session")?
            );
            format!(
                "{lead}\n\n{}\n\n{}\n\n{}",
                after_lead(&t)?,
                after_lead(&f)?,
                after_lead(&p)?
            )
        }
        _ => return None,
    };
    used.sort_unstable();
    Some(json!({
        "answerable": true, "answer": text, "used": used, "confidence": 0.9
    }))
}

/// A block answer without its first paragraph.
fn after_lead(text: &str) -> Option<&str> {
    text.split_once("\n\n").map(|(_, rest)| rest)
}

type Cite<'a> = dyn FnMut(&str) -> Option<i64> + 'a;

fn table(cite: &mut Cite) -> Option<String> {
    let (s, g, c) = (
        cite("Basic plan")?,
        cite("Growth plan")?,
        cite("Scale plan")?,
    );
    let body = json!({
        "v": 1, "id": "b1", "type": "table", "title": "Northwind plans",
        "columns": [
            { "key": "plan", "label": "Plan", "kind": "text" },
            { "key": "price", "label": "Price per seat", "kind": "money", "unit": "USD" }
        ],
        "rows": [
            { "cells": { "plan": "Basic", "price": 900 }, "cite": [s] },
            { "cells": { "plan": "Growth", "price": 2100 }, "cite": [g] },
            { "cells": { "plan": "Scale", "price": 4800 }, "cite": [c] }
        ]
    });
    Some(format!(
        "Northwind has three plans, from $900 to $4,800 a seat [{s}] [{c}].\n\n{}",
        fence("table", body)
    ))
}

fn bar(cite: &mut Cite, invented: bool) -> Option<String> {
    let q = [
        cite("in Q1")?,
        cite("in Q2")?,
        cite("in Q3")?,
        cite("in Q4")?,
    ];
    // The forecast quarter is a number no statement has.
    let last = if invented { 999 } else { 210 };
    let body = json!({
        "v": 1, "id": "b1", "type": "chart", "kind": "bar", "title": "Northwind bookings by quarter",
        "x": { "label": "Quarter", "values": ["Q1", "Q2", "Q3", "Q4"] },
        "series": [{ "name": "Bookings", "values": [120, 180, 150, last], "cite": q }]
    });
    Some(format!(
        "Northwind bookings were 120 in Q1 and 210 in Q4 [{}] [{}].\n\n{}",
        q[0],
        q[3],
        fence("chart", body)
    ))
}

fn pie(cite: &mut Cite) -> Option<String> {
    let r = [
        cite("Americas region")?,
        cite("Europe region")?,
        cite("Asia region")?,
    ];
    let body = json!({
        "v": 1, "id": "b1", "type": "chart", "kind": "pie", "title": "Northwind volume by region",
        "x": { "label": "Region", "values": ["Americas", "Europe", "Asia"] },
        "series": [{ "name": "Share of volume", "unit": "%", "values": [45, 35, 20], "cite": r }]
    });
    Some(format!(
        "Most Northwind volume, 45 percent, is in the Americas [{}].\n\n{}",
        r[0],
        fence("chart", body)
    ))
}

fn figures(cite: &mut Cite) -> Option<String> {
    let (c, r, h) = (
        cite("active customers")?,
        cite("net retention")?,
        cite("annual churn")?,
    );
    let body = json!({
        "v": 1, "id": "b1", "type": "figures",
        "items": [
            { "label": "Active customers", "value": "340", "cite": [c] },
            { "label": "Net retention", "value": "112%", "change": "+4 points", "cite": [r] },
            { "label": "Annual churn", "value": "3%", "cite": [h] }
        ]
    });
    Some(format!(
        "Northwind has 340 active customers and 112 percent net retention [{c}] [{r}].\n\n{}",
        fence("figures", body)
    ))
}

fn steps(cite: &mut Cite) -> Option<String> {
    let (k, d, t) = (
        cite("kickoff call")?,
        cite("data sources")?,
        cite("training session")?,
    );
    let body = json!({
        "v": 1, "id": "b1", "type": "steps",
        "items": [
            { "title": "Kickoff call", "detail": "Week 1", "cite": [k] },
            { "title": "Connect the data sources", "detail": "Week 2", "cite": [d] },
            { "title": "Training session", "detail": "Week 4", "cite": [t] }
        ]
    });
    Some(format!(
        "The Northwind rollout takes four weeks, in three steps [{k}] [{t}].\n\n{}",
        fence("steps", body)
    ))
}
