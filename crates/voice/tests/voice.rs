#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_graph::Graph;
use ko_interview::{AutonomyFacts, AutonomyPolicy, Proposal, Sessions, TopicTrust};
use ko_kernel::*;
use ko_models::{
    MockChat, MockStt, MockTts, ModelError, ModelSet, OpenAiCompatStt, OpenAiCompatTts,
};
use ko_policy::{Authorized, Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref, Store};
use ko_voice::{MAX_AUDIO_BYTES, VoiceError, VoiceSessions};

const MARKER: &[u8] = b"AUDIO-MARKER-7f3a9c-do-not-persist";

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn ctx(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

struct Fx {
    store: MemoryStore,
    graph: Graph,
    tenant: TenantId,
    alice: PersonId,
    chat: Arc<MockChat>,
    stt: Arc<MockStt>,
    tts: Arc<MockTts>,
    voice: VoiceSessions,
    interview: InterviewId,
}

impl Fx {
    fn alice(&self) -> TenantCtx {
        ctx(self.tenant, Actor::Person(self.alice))
    }
    fn sys(&self) -> TenantCtx {
        ctx(self.tenant, Actor::System)
    }
    fn say(&self, m: &str, done: bool) {
        self.chat
            .push_json(serde_json::json!({"message": m, "done": done}));
    }
    async fn sources(&self) -> Vec<Record<Source>> {
        let view = self.graph.view(&self.sys(), &Ref::main()).await.unwrap();
        view.records::<Source>()
            .await
            .unwrap()
            .into_iter()
            .map(Authorized::into_inner)
            .collect()
    }
}

async fn fx(with_tts: bool) -> Fx {
    let store = MemoryStore::new();
    let graph = Graph::new(
        Arc::new(store.clone()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let person = |name: &str| Person {
        id: PersonId::new(),
        display_name: name.into(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin = person("Ada");
    let admin_id = admin.id;
    graph
        .bootstrap(&ctx(tenant, Actor::Person(admin_id)), admin)
        .await
        .unwrap();
    let alice = person("Alice");
    let alice_id = alice.id;
    graph
        .add_person(
            &ctx(tenant, Actor::Person(admin_id)),
            alice,
            &["member"],
            &[],
        )
        .await
        .unwrap();

    let chat = Arc::new(MockChat::new());
    let sessions = Sessions::new(graph.clone(), chat.clone(), AutonomyPolicy::default());
    let interview = sessions
        .propose(
            &ctx(tenant, Actor::System),
            Proposal {
                interviewee: alice_id,
                topic: "ops".into(),
                questions: vec![],
                mode: InterviewMode::Voice,
                language: "en".into(),
                facts: AutonomyFacts {
                    topic_labels: LabelSet::empty(),
                    interviewee_roles: BTreeSet::new(),
                    campaign_size: 1,
                    invites_last_7_days: 0,
                    trust: TopicTrust::default(),
                },
            },
            ts(),
        )
        .await
        .unwrap()
        .value
        .id;
    let stt = Arc::new(MockStt::new());
    let tts = Arc::new(MockTts::new());
    let mut set = ModelSet::offline(chat.clone());
    set.stt = Some(stt.clone());
    if with_tts {
        set.tts = Some(tts.clone());
    }
    let voice = VoiceSessions::new(sessions, set).unwrap();
    Fx {
        store,
        graph,
        tenant,
        alice: alice_id,
        chat,
        stt,
        tts,
        voice,
        interview,
    }
}

/// True when `needle` appears in the serialised form of any node, edge or commit metadata
/// changed by any commit on any branch.
async fn appears_in_any_commit(f: &Fx, needle: &[u8]) -> bool {
    let sys = f.sys();
    let mut scanned = 0;
    for b in f.store.branches(&sys).await.unwrap() {
        let log = f
            .store
            .log(&sys, &Ref::Branch(b.name), 10_000)
            .await
            .unwrap();
        for c in log {
            let at = Ref::Commit(c.id);
            let mut blobs = vec![serde_json::to_vec(&c.meta).unwrap()];
            for n in &c.changed_nodes {
                if let Some(node) = f.store.get_node(&sys, &at, *n).await.unwrap() {
                    blobs.push(serde_json::to_vec(&node).unwrap());
                }
            }
            for e in &c.changed_edges {
                if let Some(edge) = f.store.get_edge(&sys, &at, *e).await.unwrap() {
                    blobs.push(serde_json::to_vec(&edge).unwrap());
                }
            }
            for blob in blobs {
                scanned += 1;
                if blob.windows(needle.len()).any(|w| w == needle) {
                    return true;
                }
            }
        }
    }
    assert!(scanned > 5, "the scan looked at too little ({scanned})");
    false
}

fn audio_with_marker() -> Vec<u8> {
    let mut a = vec![0u8, 1, 2, 3];
    a.extend_from_slice(MARKER);
    a.extend_from_slice(&[9, 9, 9]);
    a
}

#[tokio::test]
async fn consent_is_required_and_start_speaks() {
    let f = fx(true).await;
    let r = f.voice.start(&f.alice(), f.interview, false, ts()).await;
    assert!(matches!(r, Err(VoiceError::ConsentRequired)), "{r:?}");
    assert!(f.chat.requests().is_empty());
    assert!(f.tts.requests().is_empty());

    f.say("Hello, shall we begin?", false);
    f.tts.push_audio(vec![1u8, 2, 3]);
    let t = f
        .voice
        .start(&f.alice(), f.interview, true, ts())
        .await
        .unwrap();
    assert_eq!(t.interviewer_text, "Hello, shall we begin?");
    assert_eq!(t.interviewer_audio, Some(vec![1u8, 2, 3]));
    assert_eq!(t.audio_mime, "audio/mpeg");
    assert!(!t.done);
    assert!(t.transcript.text.is_empty());
    assert_eq!(f.tts.requests()[0].0, "Hello, shall we begin?");
}

#[tokio::test]
async fn reply_stores_transcript_with_language_and_never_the_audio() {
    let f = fx(true).await;
    f.say("Q1", false);
    f.tts.push_audio(vec![5u8]);
    f.voice
        .start(&f.alice(), f.interview, true, ts())
        .await
        .unwrap();

    f.stt.push_transcript("  Wir deployen freitags.  ", "de");
    f.say("Warum freitags?", false);
    f.tts.push_audio(vec![6u8]);
    let t = f
        .voice
        .reply(
            &f.alice(),
            f.interview,
            &audio_with_marker(),
            "audio/webm;codecs=opus",
            true,
            ts(),
        )
        .await
        .unwrap();
    assert_eq!(t.transcript.text, "Wir deployen freitags.");
    assert_eq!(t.transcript.language, "de");
    assert_eq!(t.interviewer_text, "Warum freitags?");
    assert_eq!(t.interviewer_audio, Some(vec![6u8]));
    // The next question is synthesised in the transcript's language.
    assert_eq!(f.tts.requests().last().unwrap().1, "de");

    let calls = f.stt.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].mime, "audio/webm;codecs=opus");
    assert_eq!(calls[0].audio_len, audio_with_marker().len());

    let sources = f.sources().await;
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].value.kind, SourceKind::InterviewTurn);
    assert_eq!(
        sources[0].value.content,
        SourceContent::Inline {
            text: "Wir deployen freitags.".into(),
            language: "de".into()
        }
    );
    assert!(
        sources[0]
            .labels
            .contains(&Label::new("confidential").unwrap())
    );

    // Control: the scan finds the transcript text that is stored, and finds no audio.
    assert!(appears_in_any_commit(&f, b"Wir deployen freitags.").await);
    assert!(!appears_in_any_commit(&f, MARKER).await);
    assert!(!appears_in_any_commit(&f, &audio_with_marker()).await);
}

#[tokio::test]
async fn nothing_heard_stores_nothing() {
    let f = fx(true).await;
    f.say("Q1", false);
    f.voice
        .start(&f.alice(), f.interview, true, ts())
        .await
        .unwrap();
    let requests_before = f.chat.requests().len();

    f.stt.push_transcript("   ", "en");
    let r = f
        .voice
        .reply(&f.alice(), f.interview, b"noise", "audio/wav", false, ts())
        .await;
    assert!(matches!(r, Err(VoiceError::NothingHeard)), "{r:?}");

    // An empty recording is refused before any provider call.
    let r = f
        .voice
        .reply(&f.alice(), f.interview, b"", "audio/wav", false, ts())
        .await;
    assert!(matches!(r, Err(VoiceError::NothingHeard)), "{r:?}");
    assert_eq!(f.stt.calls().len(), 1);
    assert!(f.sources().await.is_empty());
    assert_eq!(f.chat.requests().len(), requests_before);
}

#[tokio::test]
async fn size_and_mime_limits_are_enforced_before_any_provider_call() {
    let f = fx(true).await;
    f.say("Q1", false);
    f.voice
        .start(&f.alice(), f.interview, true, ts())
        .await
        .unwrap();

    let big = vec![0u8; MAX_AUDIO_BYTES + 1];
    let r = f
        .voice
        .reply(&f.alice(), f.interview, &big, "audio/wav", false, ts())
        .await;
    assert!(matches!(r, Err(VoiceError::AudioTooLarge { .. })), "{r:?}");
    for bad in ["video/mp4", ""] {
        let r = f
            .voice
            .reply(&f.alice(), f.interview, b"abc", bad, false, ts())
            .await;
        assert!(matches!(r, Err(VoiceError::UnsupportedMime(_))), "{r:?}");
    }
    assert!(f.stt.calls().is_empty());
    assert!(f.sources().await.is_empty());

    // Exactly the limit passes, and the mime match ignores case.
    f.stt.push_transcript("ok", "en");
    f.say("Q2", false);
    let at_limit = vec![0u8; MAX_AUDIO_BYTES];
    f.voice
        .reply(&f.alice(), f.interview, &at_limit, "AUDIO/WAV", false, ts())
        .await
        .unwrap();
    assert_eq!(f.stt.calls().len(), 1);
}

#[tokio::test]
async fn tts_failure_or_absence_does_not_fail_the_turn() {
    let f = fx(true).await;
    f.say("Q1", false);
    f.tts.push_error("synth down");
    let t = f
        .voice
        .start(&f.alice(), f.interview, true, ts())
        .await
        .unwrap();
    assert_eq!(t.interviewer_text, "Q1");
    assert_eq!(t.interviewer_audio, None);

    f.stt.push_transcript("answer", "en");
    f.say("Q2", true);
    f.tts.push_error("still down");
    let t = f
        .voice
        .reply(&f.alice(), f.interview, b"abc", "audio/ogg", false, ts())
        .await
        .unwrap();
    assert_eq!(t.interviewer_text, "Q2");
    assert!(t.done);
    assert_eq!(t.interviewer_audio, None);
    assert_eq!(f.sources().await.len(), 1);

    // No TTS configured at all.
    let g = fx(false).await;
    g.say("Q1", false);
    let t = g
        .voice
        .start(&g.alice(), g.interview, true, ts())
        .await
        .unwrap();
    assert_eq!(t.interviewer_audio, None);
}

#[tokio::test]
async fn stt_failure_stores_nothing() {
    let f = fx(true).await;
    f.say("Q1", false);
    f.voice
        .start(&f.alice(), f.interview, true, ts())
        .await
        .unwrap();
    f.stt.push_error("stt down");
    let r = f
        .voice
        .reply(&f.alice(), f.interview, b"abc", "audio/wav", false, ts())
        .await;
    assert!(
        matches!(r, Err(VoiceError::Model(ModelError::Scripted(_)))),
        "{r:?}"
    );
    assert!(f.sources().await.is_empty());
}

#[tokio::test]
async fn speech_to_text_is_required_and_regulated_mode_applies() {
    let f = fx(false).await;
    let sessions = || Sessions::new(f.graph.clone(), f.chat.clone(), AutonomyPolicy::default());
    let r = VoiceSessions::new(sessions(), ModelSet::offline(f.chat.clone()));
    assert!(matches!(r, Err(VoiceError::NoSpeechToText)));

    let mk = |stt: OpenAiCompatStt, tts: Option<OpenAiCompatTts>| {
        let mut set = ModelSet::offline(f.chat.clone());
        set.stt = Some(Arc::new(stt));
        set.tts = tts.map(|t| Arc::new(t) as Arc<dyn ko_models::TextToSpeech>);
        VoiceSessions::new(sessions(), set).unwrap()
    };
    // Unregulated: anything goes.
    assert!(
        mk(OpenAiCompatStt::new("http://x", None, "m"), None)
            .with_regulated(false)
            .is_ok()
    );
    // Regulated: an unvetted speech-to-text provider is refused.
    let r = mk(OpenAiCompatStt::new("http://x", None, "m"), None).with_regulated(true);
    assert!(
        matches!(r, Err(VoiceError::Model(ModelError::NotPermitted(ref m))) if m.contains("stt")),
        "{r:?}"
    );
    // A vetted stt with an unvetted tts is refused too.
    let r = mk(
        OpenAiCompatStt::new("http://x", None, "m").self_hosted(true),
        Some(OpenAiCompatTts::new("http://x", None, "m")),
    )
    .with_regulated(true);
    assert!(
        matches!(r, Err(VoiceError::Model(ModelError::NotPermitted(ref m))) if m.contains("tts")),
        "{r:?}"
    );
    // Both vetted: allowed.
    assert!(
        mk(
            OpenAiCompatStt::new("http://x", None, "m").self_hosted(true),
            Some(OpenAiCompatTts::new("http://x", None, "m").covered_by_agreement(true)),
        )
        .with_regulated(true)
        .is_ok()
    );
}
