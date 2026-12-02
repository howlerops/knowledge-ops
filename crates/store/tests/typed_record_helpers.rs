#![allow(clippy::unwrap_used, unused_imports)]
mod common;
use common::*;
use ko_kernel::*;
use ko_store::*;

#[tokio::test]
async fn typed_record_helpers() {
    let (store, ctx) = setup().await;
    let mk = |name: &str| {
        Record::new(Team {
            id: TeamId::new(),
            name: name.to_owned(),
        })
        .with_labels(LabelSet::from_labels([label("hr")]))
        .with_scope(ScopeId::new())
    };
    let (t1, t2) = (mk("a"), mk("b"));
    let role = Record::new(Role {
        id: RoleId::new(),
        name: "r".into(),
        clearances: LabelSet::empty(),
    });
    let mut c = ChangeSet::new();
    c.put_record(&t1)
        .unwrap()
        .put_record(&t2)
        .unwrap()
        .put_record(&role)
        .unwrap();
    assert!(!c.is_empty());
    store.commit(&ctx, &main(), None, c, meta(1)).await.unwrap();

    let at = Ref::main();
    let got = get_record::<Team>(&store, &ctx, &at, t1.value.node_id())
        .await
        .unwrap();
    assert_eq!(got, Some(t1.clone()));
    assert!(
        get_record::<Team>(&store, &ctx, &at, NodeId::new())
            .await
            .unwrap()
            .is_none()
    );
    // Wrong type is a kernel error.
    let err = get_record::<Role>(&store, &ctx, &at, t1.value.node_id()).await;
    assert!(matches!(
        err,
        Err(StoreError::Kernel(KernelError::TypeMismatch { .. }))
    ));
    let mut teams = records_of::<Team>(&store, &ctx, &at).await.unwrap();
    assert_eq!(teams.len(), 2);
    teams.sort_by_key(|r| r.value.name.clone());
    assert_eq!(teams, vec![t1, t2]);
    assert_eq!(
        records_of::<Role>(&store, &ctx, &at).await.unwrap(),
        vec![role]
    );
    assert!(
        records_of::<Goal>(&store, &ctx, &at)
            .await
            .unwrap()
            .is_empty()
    );
}
