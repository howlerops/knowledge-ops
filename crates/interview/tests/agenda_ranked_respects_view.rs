#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::Agenda;
use ko_kernel::*;
use ko_store::Ref;

#[tokio::test]
async fn agenda_ranked_respects_view() {
    let env = env().await;
    let member = env.add("Mia", &["member"]).await;
    let open_q = env.add_question("open", 0.3, None, &[]).await;
    let secret_q = env
        .add_question("secret", 0.9, None, &["confidential"])
        .await;
    // A question that is no longer open is not ranked at all.
    let asked = QuestionId::new();
    env.write(|tx| {
        tx.put(Record::new(Question {
            id: asked,
            text: "asked".to_owned(),
            status: QuestionStatus::Asked,
            priority: 0.9,
            target: None,
        }))
        .unwrap();
    })
    .await;

    let agenda = Agenda::new(env.graph.clone());
    let ids = |view| {
        let agenda = &agenda;
        async move {
            agenda
                .ranked(&view)
                .await
                .unwrap()
                .into_iter()
                .map(|(q, _)| q.value.value.id)
                .collect::<Vec<_>>()
        }
    };
    let member_view = env
        .graph
        .view(&env.ctx(member), &Ref::main())
        .await
        .unwrap();
    assert_eq!(ids(member_view).await, vec![open_q]);
    let admin_view = env
        .graph
        .view(&env.ctx(env.admin), &Ref::main())
        .await
        .unwrap();
    assert_eq!(ids(admin_view).await, vec![secret_q, open_q]);
}
