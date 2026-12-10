#![allow(clippy::unwrap_used, dead_code, unused_imports)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_graph::{Graph, Tx};
use ko_kernel::*;
use ko_ontology::{Ontology, TypeDef};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref, Store};

pub struct Env {
    pub graph: Graph,
    pub tenant: TenantId,
    pub admin: PersonId,
}

pub fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

pub fn label(l: &str) -> Label {
    Label::new(l).unwrap()
}

pub fn labels(ls: &[&str]) -> LabelSet {
    LabelSet::from_labels(ls.iter().map(|l| label(l)))
}

pub fn ctx_for(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

pub async fn env() -> Env {
    let graph = Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".to_owned(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    graph
        .bootstrap(&ctx_for(tenant, Actor::Person(admin_id)), admin)
        .await
        .unwrap();
    Env {
        graph,
        tenant,
        admin: admin_id,
    }
}

impl Env {
    pub fn ctx(&self, p: PersonId) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(p))
    }

    pub fn sys(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::System)
    }

    pub async fn add(&self, name: &str, roles: &[&str]) -> PersonId {
        let p = Person {
            id: PersonId::new(),
            display_name: name.to_owned(),
            email: None,
            manager: None,
            locale: None,
        };
        let id = p.id;
        self.graph
            .add_person(&self.ctx(self.admin), p, roles, &[])
            .await
            .unwrap();
        id
    }

    /// Runs `f` against a system tx on main and commits.
    pub async fn write(&self, f: impl FnOnce(&mut Tx)) {
        let mut tx = self
            .graph
            .tx(&self.sys(), &BranchName::main())
            .await
            .unwrap();
        f(&mut tx);
        tx.commit_at(Cause::Human, "test", Vec::new(), ts())
            .await
            .unwrap();
    }

    pub async fn add_goal(&self, title: &str) -> GoalId {
        let id = GoalId::new();
        self.write(|tx| {
            tx.put(Record::new(Goal {
                id,
                kind: GoalKind::Goal,
                title: title.to_owned(),
                description: String::new(),
                parent: None,
            }))
            .unwrap();
        })
        .await;
        id
    }

    pub async fn add_question(
        &self,
        text: &str,
        priority: f64,
        target: Option<NodeId>,
        question_labels: &[&str],
    ) -> QuestionId {
        let id = QuestionId::new();
        self.write(|tx| {
            tx.put(
                Record::new(Question {
                    id,
                    text: text.to_owned(),
                    status: QuestionStatus::Open,
                    priority,
                    target,
                })
                .with_labels(labels(question_labels)),
            )
            .unwrap();
        })
        .await;
        id
    }

    pub async fn add_conflict(
        &self,
        owner: Option<PersonId>,
        status: ConflictStatus,
    ) -> ConflictId {
        let id = ConflictId::new();
        self.write(|tx| {
            tx.put(Record::new(Conflict {
                id,
                claims: Vec::new(),
                status,
                owner,
                summary: "disagreement".to_owned(),
                resolution: None,
                opened_at: ts(),
            }))
            .unwrap();
        })
        .await;
        id
    }

    pub async fn link(&self, ty: &str, from: NodeId, to: NodeId) {
        self.write(|tx| {
            tx.link(ty, from, to);
        })
        .await;
    }

    /// A claim about `subject` asserted by `by`.
    pub async fn add_claim(
        &self,
        subject: NodeId,
        by: Option<PersonId>,
        status: ClaimStatus,
    ) -> ClaimId {
        let sid = SourceId::new();
        let id = ClaimId::new();
        self.write(|tx| {
            tx.add_source(Record::new(Source {
                id: sid,
                kind: SourceKind::Other("test".to_owned()),
                uri: None,
                content: SourceContent::Inline {
                    text: "x".to_owned(),
                    language: "en".to_owned(),
                },
                author: by,
                captured_at: ts(),
            }))
            .unwrap();
            tx.assert_claim(
                Claim {
                    id,
                    subject,
                    predicate: "is".to_owned(),
                    object: ClaimObject::Value(serde_json::json!("y")),
                    statement: "s is y".to_owned(),
                    kind: ClaimKind::Fact,
                    status,
                    belief: LogOdds::ZERO,
                    confidential: false,
                    asserted_at: ts(),
                },
                &[sid],
                by,
                &[],
            )
            .unwrap();
        })
        .await;
        id
    }

    pub async fn add_ontology(&self, types: &[&str]) {
        let target = Ontology {
            types: types
                .iter()
                .map(|n| TypeDef {
                    name: (*n).to_owned(),
                    description: String::new(),
                    props: Vec::new(),
                    serves_goals: Vec::new(),
                    half_life_days: None,
                })
                .collect(),
            relations: Vec::new(),
        };
        let ctx = self.sys();
        let store = self.graph.system_store(&ctx).unwrap();
        let cs = ko_ontology::changes_to(&*store, &ctx, &BranchName::main(), &target)
            .await
            .unwrap();
        let head = store.resolve(&ctx, &Ref::main()).await.unwrap();
        let meta = CommitMeta {
            actor: Actor::System,
            cause: Cause::Human,
            message: "ontology".to_owned(),
            derived_from: Vec::new(),
            at: ts(),
        };
        store
            .commit(&ctx, &BranchName::main(), Some(&head), cs, meta)
            .await
            .unwrap();
    }

    pub async fn add_domain_node(&self, ty: &str, name: &str) -> NodeId {
        let id = NodeId::new();
        let mut props = BTreeMap::new();
        props.insert("name".to_owned(), serde_json::json!(name));
        self.write(|tx| {
            tx.put_node(Node {
                id,
                ty: TypeName::new(ty),
                props,
                labels: LabelSet::empty(),
                scopes: BTreeSet::new(),
            })
            .unwrap();
        })
        .await;
        id
    }

    pub async fn questions(&self) -> Vec<Record<Question>> {
        let view = self.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        view.records::<Question>()
            .await
            .unwrap()
            .into_iter()
            .map(Authorized::into_inner)
            .collect()
    }
}

pub use ko_policy::Authorized;

// ---------- session helpers ----------

use ko_interview::{AutonomyFacts, Proposal, Sessions, TopicTrust};
use ko_models::MockChat;

pub struct Sx {
    pub env: Env,
    pub mock: Arc<MockChat>,
    pub sessions: Sessions,
    pub alice: PersonId,
    pub bob: PersonId,
    pub lead: PersonId,
}

pub async fn sx() -> Sx {
    let env = env().await;
    let alice = env.add("Alice", &["member"]).await;
    let bob = env.add("Bob", &["member"]).await;
    let lead = env.add("Lena", &["lead"]).await;
    let mock = Arc::new(MockChat::new());
    let sessions = Sessions::new(
        env.graph.clone(),
        mock.clone(),
        ko_interview::AutonomyPolicy::default(),
    );
    Sx {
        env,
        mock,
        sessions,
        alice,
        bob,
        lead,
    }
}

pub fn facts(topic_labels: &[&str], invites: u32) -> AutonomyFacts {
    AutonomyFacts {
        topic_labels: labels(topic_labels),
        interviewee_roles: BTreeSet::new(),
        campaign_size: 1,
        invites_last_7_days: invites,
        trust: TopicTrust::default(),
    }
}

pub fn proposal(
    who: PersonId,
    topic: &str,
    questions: Vec<QuestionId>,
    mode: InterviewMode,
    f: AutonomyFacts,
) -> Proposal {
    Proposal {
        interviewee: who,
        topic: topic.to_owned(),
        questions,
        mode,
        language: "en".to_owned(),
        facts: f,
    }
}

pub fn say(mock: &MockChat, message: &str, done: bool) {
    mock.push_json(serde_json::json!({ "message": message, "done": done }));
}

impl Sx {
    /// Proposes (Invite) a text interview for alice with one question.
    pub async fn scheduled(&self, topic_labels: &[&str]) -> (InterviewId, QuestionId) {
        let q = self
            .env
            .add_question("How do deploys work?", 0.3, None, &[])
            .await;
        let rec = self
            .sessions
            .propose(
                &self.env.sys(),
                proposal(
                    self.alice,
                    "Deploys",
                    vec![q],
                    InterviewMode::Text,
                    facts(topic_labels, 0),
                ),
                ts(),
            )
            .await
            .unwrap();
        (rec.value.id, q)
    }

    pub async fn interview(&self, id: InterviewId) -> Record<Interview> {
        let view = self
            .env
            .graph
            .view(&self.env.sys(), &Ref::main())
            .await
            .unwrap();
        view.record::<Interview>(id.into())
            .await
            .unwrap()
            .unwrap()
            .into_inner()
    }

    pub async fn sources(&self) -> Vec<Record<Source>> {
        let view = self
            .env
            .graph
            .view(&self.env.sys(), &Ref::main())
            .await
            .unwrap();
        let mut v: Vec<_> = view
            .records::<Source>()
            .await
            .unwrap()
            .into_iter()
            .map(Authorized::into_inner)
            .collect();
        v.sort_by_key(|s| s.value.captured_at);
        v
    }
}
