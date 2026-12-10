#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::Agenda;
use ko_kernel::*;
use ko_store::Ref;

/// A question node carrying an `asks` counter, as the answer engine writes it.
async fn add_asked(env: &Env, text: &str, priority: f64, asks: u64) -> QuestionId {
    let id = QuestionId::new();
    let mut node = Record::new(Question {
        id,
        text: text.to_owned(),
        status: QuestionStatus::Open,
        priority,
        target: None,
    })
    .to_node()
    .unwrap();
    node.props
        .insert("asks".to_owned(), serde_json::json!(asks));
    env.write(|tx| {
        tx.put_node(node).unwrap();
    })
    .await;
    id
}

#[tokio::test]
async fn agenda_ranked_boosts_repeated_gaps() {
    let env = env().await;
    let fresh = add_asked(&env, "fresh", 0.5, 1).await;
    let once_more = add_asked(&env, "twice", 0.3, 2).await;
    let five = add_asked(&env, "five times", 0.3, 5).await;
    let thousand = add_asked(&env, "very often", 0.3, 1000).await;
    let plain = env.add_question("no counter", 0.3, None, &[]).await;

    let agenda = Agenda::new(env.graph.clone());
    let view = env
        .graph
        .view(&env.ctx(env.admin), &Ref::main())
        .await
        .unwrap();
    let ranked = agenda.ranked(&view).await.unwrap();
    let score = |id: QuestionId| ranked.iter().find(|(q, _)| q.value.id == id).unwrap().1;

    // ln(1) adds nothing; a question without the counter counts as asked once.
    assert!((score(fresh) - 0.5).abs() < 1e-9);
    assert!((score(plain) - 0.3).abs() < 1e-9);
    assert!((score(once_more) - (0.3 + 0.3 * 2f64.ln())).abs() < 1e-9);
    assert!((score(five) - (0.3 + 0.3 * 5f64.ln())).abs() < 1e-9);
    // The boost is capped at +1.0.
    assert!((score(thousand) - 1.3).abs() < 1e-9);
    // A gap hit five times outranks a fresher one at a higher base priority.
    assert!(score(five) > score(fresh));
    let order: Vec<QuestionId> = ranked.iter().map(|(q, _)| q.value.id).collect();
    assert_eq!(order, vec![thousand, five, once_more, fresh, plain]);
}
