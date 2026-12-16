//! The Slack surface: signed requests in, answers and interview turns out.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use chrono::{DateTime, Utc};
use ko_answer::{AskContext, NoSteps, Outcome, PriorTurn, Step, StepSink};
use ko_auth::{Clock, SystemClock};
use ko_control::{Metric, UsageEvent};
use ko_kernel::{
    Actor, Conflict, ConflictId, Interview, InterviewId, InterviewMode, InterviewStatus, NodeId,
    Person, PersonId, Record, TenantCtx, TenantId,
};
use ko_store::Ref;
use ko_worker::{Runtime, TenantRuntime};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tokio::task::JoinHandle;

use crate::api::{SlackApi, SlackError};
use crate::config::{SlackConfig, SlackDirectory};
use crate::conversation::SlackEraseError;
use crate::conversation::{self, HISTORY_ANSWER_CHARS};
use crate::render::{
    DM_HINT, EMPTY_QUESTION, FAILED, FILE_FAILED, FILE_TOO_LARGE, FILES_DM_ONLY, FILES_NOT_KEPT,
    INTERVIEW_DONE, PAUSED, Rendered, UNKNOWN_PERSON, conflict_note, escape, file_added, render,
};
use crate::replies::{self, Scope, SlackReplies};
use crate::verify::verify;

/// Event ids remembered for de-duplication (Slack retries an event until it is acknowledged).
const SEEN_EVENTS: usize = 10_000;

#[derive(Clone, Copy)]
struct Who {
    tenant: TenantId,
    person: PersonId,
}

/// Where an answer goes.
struct Place {
    channel: String,
    /// The Slack thread (`thread_ts`) to answer in; `None` for a slash command, whose thread is
    /// the acknowledgement it posts.
    thread: Option<String>,
    /// A direct message: the asker's own access. Anything else is an audience.
    dm: bool,
}

/// A file shared with the bot, as Slack describes it.
struct SharedFile {
    name: String,
    mime: Option<String>,
    size: Option<u64>,
    url: String,
}

struct Incoming {
    team: String,
    user: String,
    channel: String,
    text: String,
    ts: String,
    thread_ts: Option<String>,
    dm: bool,
    files: Vec<SharedFile>,
}

/// Files in the most the bot takes from one message.
const MAX_FILES_PER_MESSAGE: usize = 5;

fn parse_files(event: &Value) -> Vec<SharedFile> {
    event
        .get("files")
        .and_then(Value::as_array)
        .map(|files| {
            files
                .iter()
                .filter_map(|f| {
                    let text = |k: &str| f.get(k).and_then(Value::as_str).map(str::to_owned);
                    Some(SharedFile {
                        name: text("name")
                            .or_else(|| text("title"))
                            .unwrap_or_else(|| "untitled".to_owned()),
                        mime: text("mimetype"),
                        size: f.get("size").and_then(Value::as_u64),
                        url: text("url_private_download").or_else(|| text("url_private"))?,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_event(body: &Value) -> Option<Incoming> {
    let event = body.get("event")?;
    // Messages by bots (our own included) and edits, joins and the like are not questions. A
    // file shared in a message is the one subtype that is.
    if event.get("bot_id").is_some()
        || event
            .get("subtype")
            .is_some_and(|t| t.as_str() != Some("file_share"))
    {
        return None;
    }
    let dm = match event.get("type")?.as_str()? {
        "app_mention" => false,
        "message" if event.get("channel_type").and_then(Value::as_str) == Some("im") => true,
        _ => return None,
    };
    let text = |k: &str| event.get(k).and_then(Value::as_str).map(str::to_owned);
    Some(Incoming {
        team: body
            .get("team_id")
            .and_then(Value::as_str)
            .or_else(|| event.get("team").and_then(Value::as_str))?
            .to_owned(),
        user: text("user")?,
        channel: text("channel")?,
        text: text("text").unwrap_or_default(),
        ts: text("ts")?,
        thread_ts: text("thread_ts"),
        dm,
        files: parse_files(event),
    })
}

/// Removes the leading `<@UBOT>` mention of an app mention.
fn strip_mention(text: &str) -> &str {
    let t = text.trim();
    match t.strip_prefix("<@").and_then(|rest| rest.split_once('>')) {
        Some((_, rest)) => rest.trim(),
        None => t,
    }
}

fn is_pause_word(text: &str) -> bool {
    let word = text
        .trim()
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    word == "stop" || word == "later"
}

fn thread_title(channel: &str, root: &str) -> String {
    format!("slack:{channel}:{root}")
}

#[derive(Default)]
struct Seen {
    ids: BTreeSet<String>,
    order: VecDeque<String>,
}

impl Seen {
    /// `true` the first time an id is seen.
    fn first(&mut self, id: &str) -> bool {
        if !self.ids.insert(id.to_owned()) {
            return false;
        }
        self.order.push_back(id.to_owned());
        while self.order.len() > SEEN_EVENTS {
            if let Some(old) = self.order.pop_front() {
                self.ids.remove(&old);
            }
        }
        true
    }
}

type ConvoKey = conversation::Key;

struct Inner {
    api: SlackApi,
    signing_secret: ko_auth::Secret,
    runtime: Runtime,
    directory: Arc<dyn SlackDirectory>,
    clock: Arc<dyn Clock>,
    seen: Mutex<Seen>,
    locks: Mutex<BTreeMap<String, Arc<AsyncMutex<()>>>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

/// The Slack surface. Cheap to clone; clones share state.
#[derive(Clone)]
pub struct SlackSurface {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for SlackSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SlackSurface(..)")
    }
}

/// The routes: `POST /slack/events` and `POST /slack/commands`.
pub fn router(surface: SlackSurface) -> Router {
    Router::new()
        .route("/slack/events", post(events))
        .route("/slack/commands", post(commands))
        .with_state(surface)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl SlackSurface {
    pub fn new(config: SlackConfig, runtime: Runtime, directory: Arc<dyn SlackDirectory>) -> Self {
        Self {
            inner: Arc::new(Inner {
                api: SlackApi::new(&config),
                signing_secret: config.signing_secret,
                runtime,
                directory,
                clock: Arc::new(SystemClock),
                seen: Mutex::default(),
                locks: Mutex::default(),
                tasks: Mutex::default(),
            }),
        }
    }

    /// Uses `clock` for the signature window and for engine timestamps (tests move it by hand).
    /// Call before the surface is cloned or mounted.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.clock = clock;
        }
        self
    }

    /// Waits for every event and command handler spawned so far. For graceful shutdown and
    /// for tests: a request is acknowledged at once and handled on a task.
    pub async fn drain(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = std::mem::take(&mut *lock(&self.inner.tasks));
            if handles.is_empty() {
                return;
            }
            for h in handles {
                let _ = h.await;
            }
        }
    }

    /// Deletes the bot's recorded replies to `person` in Slack (`chat.delete` with the bot
    /// token, which needs the `chat:write` scope). A reply already gone counts as deleted; a
    /// refusal keeps its record and is counted `pending`, or `failed` after five attempts, so
    /// nothing is reported deleted that is not. The person's own messages are theirs to delete:
    /// the bot cannot. Needs `Action::Erase`.
    pub async fn erase_replies(
        &self,
        tenant: &TenantRuntime,
        ctx: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<SlackReplies, SlackEraseError> {
        replies::delete_replies(&self.inner.api, tenant, ctx, Scope::Person(person), now).await
    }

    /// Tries again every reply of this tenant whose deletion was refused, `failed` ones
    /// included (the admin's retry). Needs `Action::Erase`.
    pub async fn retry_deletions(
        &self,
        tenant: &TenantRuntime,
        ctx: &TenantCtx,
        now: DateTime<Utc>,
    ) -> Result<SlackReplies, SlackEraseError> {
        let scope = Scope::Refused {
            include_failed: true,
        };
        replies::delete_replies(&self.inner.api, tenant, ctx, scope, now).await
    }

    /// The automatic retry: for every active tenant, the replies whose deletion was refused and
    /// has not yet failed for good. Meant to be called on a timer by the host. A tenant that
    /// cannot be read is skipped (and logged).
    pub async fn retry_pending_deletions(
        &self,
        now: DateTime<Utc>,
    ) -> Vec<(TenantId, SlackReplies)> {
        let mut out = Vec::new();
        let Ok(tenants) = self.inner.runtime.registry().list().await else {
            return out;
        };
        for t in tenants {
            if t.status != ko_control::TenantStatus::Active {
                continue;
            }
            let Ok(rt) = self.inner.runtime.tenant(t.id).await else {
                continue;
            };
            let scope = Scope::Refused {
                include_failed: false,
            };
            match replies::delete_replies(&self.inner.api, &rt, &rt.system_ctx(), scope, now).await
            {
                Ok(r) if r != SlackReplies::default() => out.push((t.id, r)),
                Ok(_) => {}
                Err(_) => tracing::warn!("could not retry the deletion of Slack replies"),
            }
        }
        out
    }

    /// A scheduled invitation: opens the person's direct message with the bot and starts the
    /// given `Scheduled` text interview (the first question is posted). `slack_user` must be
    /// the Slack user the directory maps to `person`, so an invitation can never be sent to
    /// someone else.
    pub async fn start_scheduled_interview(
        &self,
        tenant: TenantId,
        person: PersonId,
        slack_user: &str,
        interview: InterviewId,
    ) -> Result<(), SlackError> {
        let inner = &self.inner;
        if inner.directory.person_for_user(tenant, slack_user).await != Some(person) {
            return Err(SlackError::UnknownIdentity);
        }
        let rt = inner
            .runtime
            .tenant(tenant)
            .await
            .map_err(|_| SlackError::Internal)?;
        inner
            .begin_interview(&rt, Who { tenant, person }, slack_user, "", Some(interview))
            .await
    }

    fn verified(&self, headers: &HeaderMap, body: &[u8]) -> bool {
        let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let (Some(ts), Some(sig)) = (get("x-slack-request-timestamp"), get("x-slack-signature"))
        else {
            return false;
        };
        verify(
            &self.inner.signing_secret,
            self.inner.clock.now().timestamp(),
            ts,
            sig,
            body,
        )
    }

    fn spawn(&self, fut: impl Future<Output = ()> + Send + 'static) {
        let handle = tokio::spawn(fut);
        let mut tasks = lock(&self.inner.tasks);
        tasks.retain(|h| !h.is_finished());
        tasks.push(handle);
    }
}

fn unauthorized() -> Response {
    StatusCode::UNAUTHORIZED.into_response()
}

fn ephemeral(text: &str) -> Response {
    axum::Json(json!({ "response_type": "ephemeral", "text": text })).into_response()
}

async fn events(State(surface): State<SlackSurface>, headers: HeaderMap, body: Bytes) -> Response {
    // Nothing is read from the body before the signature is proven.
    if !surface.verified(&headers, &body) {
        return unauthorized();
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match payload.get("type").and_then(Value::as_str) {
        Some("url_verification") => match payload.get("challenge").and_then(Value::as_str) {
            Some(challenge) => axum::Json(json!({ "challenge": challenge })).into_response(),
            None => StatusCode::BAD_REQUEST.into_response(),
        },
        Some("event_callback") => {
            let fresh = match payload.get("event_id").and_then(Value::as_str) {
                Some(id) => lock(&surface.inner.seen).first(id),
                None => true,
            };
            if fresh && let Some(incoming) = parse_event(&payload) {
                let inner = surface.inner.clone();
                surface.spawn(async move { inner.on_message(incoming).await });
            }
            StatusCode::OK.into_response()
        }
        _ => StatusCode::OK.into_response(),
    }
}

async fn commands(
    State(surface): State<SlackSurface>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !surface.verified(&headers, &body) {
        return unauthorized();
    }
    let form: BTreeMap<String, String> = url::form_urlencoded::parse(&body)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let field = |k: &str| form.get(k).cloned().unwrap_or_default();
    let (command, text, user, team, channel) = (
        field("command"),
        field("text"),
        field("user_id"),
        field("team_id"),
        field("channel_id"),
    );
    let inner = surface.inner.clone();
    let Some(who) = inner.identify(&team, &user).await else {
        return ephemeral(UNKNOWN_PERSON);
    };
    match command.as_str() {
        "/ask" => {
            let question = text.trim().to_owned();
            if question.is_empty() {
                return ephemeral("Usage: /ask followed by your question.");
            }
            let dm = channel.starts_with('D');
            surface.spawn(async move {
                inner.on_command_ask(who, channel, dm, question).await;
            });
            StatusCode::OK.into_response()
        }
        "/interview" => {
            surface.spawn(async move {
                inner.on_command_interview(who, user, text).await;
            });
            ephemeral("I am sending you a direct message to begin.")
        }
        _ => ephemeral("I do not know that command."),
    }
}

/// Who a reply is for, to record it by id once Slack has given it a `ts`.
struct ReplyLog<'a> {
    tenant: &'a TenantRuntime,
    person: PersonId,
    now: DateTime<Utc>,
}

impl ReplyLog<'_> {
    async fn posted(&self, channel: &str, ts: &str) {
        replies::record(self.tenant, channel, ts, self.person, self.now).await;
    }
}

/// Posts the acknowledgement the moment the engine emits it, remembers where, and later
/// replaces it with the answer.
struct AckSink<'a> {
    api: &'a SlackApi,
    /// Where each reply is recorded by id, so erasing the asker can delete it (spec 0077).
    log: ReplyLog<'a>,
    channel: &'a str,
    thread: Option<&'a str>,
    quote: Option<&'a str>,
    ts: Mutex<Option<String>>,
}

impl<'a> AckSink<'a> {
    fn new(api: &'a SlackApi, log: ReplyLog<'a>, place: &'a Place, quote: Option<&'a str>) -> Self {
        Self {
            api,
            log,
            channel: &place.channel,
            thread: place.thread.as_deref(),
            quote,
            ts: Mutex::new(None),
        }
    }

    fn ts(&self) -> Option<String> {
        lock(&self.ts).clone()
    }

    /// Replaces the acknowledgement with the final message (or posts it if none was posted).
    async fn finish(&self, rendered: &Rendered) {
        let result = match self.ts() {
            Some(ts) => {
                self.api
                    .update(self.channel, &ts, &rendered.text, rendered.blocks.as_ref())
                    .await
            }
            None => self
                .api
                .post(
                    self.channel,
                    &rendered.text,
                    rendered.blocks.as_ref(),
                    self.thread,
                )
                .await
                .map(|ts| {
                    *lock(&self.ts) = Some(ts);
                }),
        };
        if result.is_ok()
            && let Some(ts) = self.ts()
        {
            // Idempotent: the acknowledgement's ts was recorded when it was posted.
            self.log.posted(self.channel, &ts).await;
        }
        if let Err(e) = result {
            tracing::warn!(error = %e, "could not deliver the answer to Slack");
        }
    }
}

#[async_trait]
impl StepSink for AckSink<'_> {
    async fn emit(&self, step: Step) {
        let Step::Ack { text } = step else { return };
        if self.ts().is_some() {
            return;
        }
        let lead = self
            .quote
            .map_or_else(String::new, |q| format!("> {}\n", escape(q)));
        let message = format!("{lead}{}", escape(&text));
        match self
            .api
            .post(self.channel, &message, None, self.thread)
            .await
        {
            Ok(ts) => {
                *lock(&self.ts) = Some(ts.clone());
                self.log.posted(self.channel, &ts).await;
            }
            Err(e) => tracing::warn!(error = %e, "could not post the acknowledgement"),
        }
    }
}

impl Inner {
    async fn identify(&self, team: &str, user: &str) -> Option<Who> {
        let tenant = self.directory.tenant_for_team(team).await?;
        let person = self.directory.person_for_user(tenant, user).await?;
        Some(Who { tenant, person })
    }

    async fn say(&self, channel: &str, thread: Option<&str>, text: &str) {
        if let Err(e) = self.api.post(channel, text, None, thread).await {
            tracing::warn!(error = %e, "could not post to Slack");
        }
    }

    /// [`Inner::say`] for text of the interviewer, which is conditioned on what the person
    /// said: the reply is recorded by id so erasing the person can delete it (spec 0077).
    async fn say_to(&self, tenant: &TenantRuntime, person: PersonId, channel: &str, text: &str) {
        match self.api.post(channel, text, None, None).await {
            Ok(ts) => replies::record(tenant, channel, &ts, person, self.clock.now()).await,
            Err(e) => tracing::warn!(error = %e, "could not post to Slack"),
        }
    }

    /// Serialises the messages of one conversation, so follow-ups see the earlier answers.
    async fn conversation_lock(&self, key: String) -> OwnedMutexGuard<()> {
        let mutex = {
            let mut locks = lock(&self.locks);
            locks.retain(|_, m| Arc::strong_count(m) > 1);
            locks.entry(key).or_default().clone()
        };
        mutex.lock_owned().await
    }

    // ---- events -----------------------------------------------------------------------

    async fn on_message(&self, inc: Incoming) {
        let thread = if inc.dm {
            inc.thread_ts.clone()
        } else {
            Some(inc.thread_ts.clone().unwrap_or_else(|| inc.ts.clone()))
        };
        let Some(who) = self.identify(&inc.team, &inc.user).await else {
            self.say(&inc.channel, thread.as_deref(), UNKNOWN_PERSON)
                .await;
            return;
        };
        let tenant = match self.runtime.tenant(who.tenant).await {
            Ok(t) => t,
            Err(_) => {
                tracing::warn!("tenant unavailable for a Slack message");
                self.say(&inc.channel, thread.as_deref(), FAILED).await;
                return;
            }
        };
        if !inc.files.is_empty() {
            if !inc.dm {
                // Files are kept for a person, in a place only they can see: never in a channel.
                self.say(&inc.channel, thread.as_deref(), FILES_DM_ONLY)
                    .await;
                return;
            }
            let root = inc.thread_ts.clone().unwrap_or_else(|| inc.ts.clone());
            let lock_key = format!("{}:{}:{root}", who.tenant, inc.channel);
            let _guard = self.conversation_lock(lock_key).await;
            self.take_files(&tenant, who, &inc.channel, &root, &inc.files)
                .await;
            drop(_guard);
            let question = inc.text.trim();
            if !question.is_empty() {
                let place = Place {
                    channel: inc.channel,
                    thread: Some(root),
                    dm: true,
                };
                self.question(&tenant, who, &place, question, None).await;
            }
            return;
        }
        if inc.dm {
            // A top-level direct message is an interview turn while an interview is running.
            if inc.thread_ts.is_none()
                && let Some(iv) = self.running_interview(&tenant, who).await
            {
                self.interview_turn(&tenant, who, &inc.channel, iv, &inc.text)
                    .await;
                return;
            }
            let place = Place {
                channel: inc.channel,
                thread: Some(inc.thread_ts.unwrap_or(inc.ts)),
                dm: true,
            };
            self.question(&tenant, who, &place, &inc.text, None).await;
        } else {
            let place = Place {
                channel: inc.channel,
                thread,
                dm: false,
            };
            self.question(&tenant, who, &place, strip_mention(&inc.text), None)
                .await;
        }
    }

    /// Files shared in a direct message: fetched with the bot token, kept as the sender's own
    /// (personal: nobody else sees them until they share them) and attached to the chat thread
    /// of this Slack conversation, so questions asked there can read them.
    async fn take_files(
        &self,
        tenant: &TenantRuntime,
        who: Who,
        channel: &str,
        root: &str,
        files: &[SharedFile],
    ) {
        let say = |text: String| async move {
            self.say(channel, Some(root), &text).await;
        };
        let Ok(vault) = tenant.files() else {
            say(FILES_NOT_KEPT.to_owned()).await;
            return;
        };
        let max = vault.limits().max_bytes;
        let ctx = tenant.ctx(Actor::Person(who.person));
        let now = self.clock.now();
        let title = thread_title(channel, root);
        let Some(thread) = self.chat_thread(tenant, &ctx, Some(&title), now).await else {
            say(FILE_FAILED.to_owned()).await;
            return;
        };
        let target = ko_files::Target::Thread(ko_files::ThreadId::from(NodeId::from(thread)));
        for file in files.iter().take(MAX_FILES_PER_MESSAGE) {
            if file.size.is_some_and(|n| n > max as u64) {
                say(FILE_TOO_LARGE.to_owned()).await;
                continue;
            }
            let bytes = match self.api.download(&file.url, max).await {
                Ok(b) => b,
                Err(SlackError::FileTooLarge) => {
                    say(FILE_TOO_LARGE.to_owned()).await;
                    continue;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "could not fetch a file shared in Slack");
                    say(FILE_FAILED.to_owned()).await;
                    continue;
                }
            };
            let upload = ko_files::Upload {
                name: file.name.clone(),
                declared_mime: file.mime.clone(),
                bytes,
                placement: ko_files::Placement::Personal,
                labels: ko_kernel::LabelSet::empty(),
                now,
            };
            let uploaded = match tenant.upload_file(&ctx, upload).await {
                Ok(u) => u,
                Err(ko_worker::RuntimeError::Files(ko_files::FilesError::TooLarge { .. })) => {
                    say(FILE_TOO_LARGE.to_owned()).await;
                    continue;
                }
                Err(_) => {
                    tracing::warn!("could not keep a file shared in Slack");
                    say(FILE_FAILED.to_owned()).await;
                    continue;
                }
            };
            if vault.attach(&ctx, uploaded.item.id, target).await.is_err() {
                tracing::warn!("could not attach a file to its Slack conversation");
                say(FILE_FAILED.to_owned()).await;
                continue;
            }
            say(file_added(&uploaded.item.title, uploaded.duplicate)).await;
        }
        if files.len() > MAX_FILES_PER_MESSAGE {
            say(format!(
                "I took the first {MAX_FILES_PER_MESSAGE} files; send the rest again in another message."
            ))
            .await;
        }
    }

    async fn on_command_ask(&self, who: Who, channel: String, dm: bool, question: String) {
        let tenant = match self.runtime.tenant(who.tenant).await {
            Ok(t) => t,
            Err(_) => {
                self.say(&channel, None, FAILED).await;
                return;
            }
        };
        let place = Place {
            channel,
            thread: None,
            dm,
        };
        self.question(&tenant, who, &place, &question, Some(&question))
            .await;
    }

    async fn on_command_interview(&self, who: Who, slack_user: String, topic: String) {
        let result = match self.runtime.tenant(who.tenant).await {
            Ok(tenant) => {
                self.begin_interview(&tenant, who, &slack_user, topic.trim(), None)
                    .await
            }
            Err(_) => Err(SlackError::Internal),
        };
        if let Err(e) = result {
            tracing::warn!(error = %e, "could not start an interview in Slack");
        }
    }

    // ---- questions --------------------------------------------------------------------

    async fn question(
        &self,
        tenant: &TenantRuntime,
        who: Who,
        place: &Place,
        text: &str,
        quote: Option<&str>,
    ) {
        let text = text.trim();
        if text.is_empty() {
            self.say(&place.channel, place.thread.as_deref(), EMPTY_QUESTION)
                .await;
            return;
        }
        let _guard = match &place.thread {
            Some(root) => Some(
                self.conversation_lock(format!("{}:{}:{root}", who.tenant, place.channel))
                    .await,
            ),
            None => None,
        };
        let now = self.clock.now();
        let log = ReplyLog {
            tenant,
            person: who.person,
            now,
        };
        let sink = AckSink::new(&self.api, log, place, quote);
        let rendered = if place.dm {
            self.ask_dm(tenant, who, place, text, quote, &sink, now)
                .await
        } else {
            self.ask_channel(tenant, who, place, text, quote, &sink, now)
                .await
        };
        sink.finish(&rendered.unwrap_or_else(|| Rendered::plain(FAILED)))
            .await;
    }

    /// A direct message: one chat thread per Slack thread, all reads as the asker.
    #[allow(clippy::too_many_arguments)]
    async fn ask_dm(
        &self,
        tenant: &TenantRuntime,
        who: Who,
        place: &Place,
        text: &str,
        quote: Option<&str>,
        sink: &AckSink<'_>,
        now: DateTime<Utc>,
    ) -> Option<Rendered> {
        let ctx = tenant.ctx(Actor::Person(who.person));
        let title = place
            .thread
            .as_deref()
            .map(|root| thread_title(&place.channel, root));
        let thread = match self.chat_thread(tenant, &ctx, title.as_deref(), now).await {
            Some(t) => t,
            None => {
                tracing::warn!("could not open a chat thread for a Slack message");
                return None;
            }
        };
        // Files shared in this conversation are read for its questions.
        let has_files = match tenant.files() {
            Ok(files) => files
                .attachments(
                    &ctx,
                    ko_files::Target::Thread(ko_files::ThreadId::from(NodeId::from(thread))),
                )
                .await
                .is_ok_and(|a| !a.items.is_empty()),
            Err(_) => false,
        };
        let asked = if has_files {
            tenant
                .chat_ask_with_files(&ctx, thread, text, &[], sink, &ko_chat::Stop::new(), now)
                .await
        } else {
            tenant
                .chat_ask(&ctx, thread, text, sink, &ko_chat::Stop::new(), now)
                .await
        };
        let asked = match asked {
            Ok(a) => a,
            Err(_) => {
                tracing::warn!("a direct-message question failed");
                return None;
            }
        };
        if title.is_none()
            && let Some(ts) = sink.ts()
        {
            // The slash command's acknowledgement is the thread follow-ups will reply in.
            let _ = tenant
                .chat
                .rename(&ctx, thread, &thread_title(&place.channel, &ts), now)
                .await;
        }
        let notes = self
            .conflict_notes(tenant, &ctx, false, &open_conflicts(&asked.turn.outcome))
            .await;
        Some(render(&asked.turn.outcome, &notes, quote))
    }

    /// The chat thread of a Slack thread, created on first use. The Slack thread is recorded
    /// in the chat thread's title, so nothing needs remembering here.
    async fn chat_thread(
        &self,
        tenant: &TenantRuntime,
        ctx: &TenantCtx,
        title: Option<&str>,
        now: DateTime<Utc>,
    ) -> Option<ko_chat::ThreadId> {
        if let Some(title) = title {
            let existing = tenant.chat.list_threads(ctx).await.ok()?;
            if let Some((t, _)) = existing
                .into_iter()
                .find(|(t, role)| t.title == title && *role == ko_chat::ThreadRole::Owner)
            {
                return Some(t.id);
            }
        }
        tenant
            .chat
            .create_thread(ctx, title, now)
            .await
            .ok()
            .map(|t| t.id)
    }

    /// A channel is an audience, not one person: the answer comes from what every member of
    /// the tenant may read. Earlier exchanges of the Slack thread are public by construction.
    #[allow(clippy::too_many_arguments)]
    async fn ask_channel(
        &self,
        tenant: &TenantRuntime,
        who: Who,
        place: &Place,
        text: &str,
        quote: Option<&str>,
        sink: &AckSink<'_>,
        now: DateTime<Utc>,
    ) -> Option<Rendered> {
        // Reads are those of a plain member; the ctx is the asker's, which only attributes
        // anything written on their behalf (nothing is, for a channel).
        let ctx = tenant.ctx(Actor::Person(who.person));
        let mut key: Option<ConvoKey> = place
            .thread
            .as_ref()
            .map(|root| (who.tenant, place.channel.clone(), root.clone()));
        // The earlier exchanges of the Slack thread and what they were about (spec 0065, as
        // `ko-chat` does for a thread), so that "and the month after?" is not left without a
        // subject; all of it from what a plain member may read.
        let earlier = match &key {
            Some(k) => conversation::earlier(tenant, k).await,
            None => conversation::Earlier::default(),
        };
        let context = AskContext {
            history: earlier.history,
            focus: earlier.focus,
            last_subjects: earlier.last_subjects,
            queue_unanswered: false,
            ..AskContext::default()
        };
        let asked = match tenant
            .answers
            .ask_public(&ctx, text, &context, sink, now)
            .await
        {
            Ok(a) => a,
            Err(_) => {
                tracing::warn!("a channel question failed");
                return None;
            }
        };
        self.runtime
            .meter()
            .record(UsageEvent {
                tenant: who.tenant,
                metric: Metric::Questions,
                quantity: 1,
                at: now,
            })
            .await;
        let focus = asked.focus;
        let mut outcome = asked.outcome;
        if matches!(outcome, Outcome::Unanswered { .. })
            && self
                .own_access_would_answer(tenant, who, text, &context, now)
                .await
        {
            outcome = Outcome::Unanswered {
                text: DM_HINT.to_owned(),
                question: None,
                reason: None,
            };
        }
        let notes = if let Outcome::Answered(a) = &outcome {
            self.conflict_notes(tenant, &ctx, true, &a.open_conflicts)
                .await
        } else {
            Vec::new()
        };
        if let Outcome::Answered(a) = &outcome {
            if key.is_none() {
                key = sink.ts().map(|ts| (who.tenant, place.channel.clone(), ts));
            }
            if let Some(key) = key {
                let answer = a.text.chars().take(HISTORY_ANSWER_CHARS).collect();
                conversation::remember(
                    tenant,
                    &key,
                    PriorTurn {
                        question: text.to_owned(),
                        answer,
                    },
                    focus,
                    who.person,
                    now,
                )
                .await;
            }
        }
        Some(render(&outcome, &notes, quote))
    }

    /// Would the asker's own access give an answer where the public one gave none? Only the
    /// yes or no leaves this function.
    async fn own_access_would_answer(
        &self,
        tenant: &TenantRuntime,
        who: Who,
        text: &str,
        context: &AskContext,
        now: DateTime<Utc>,
    ) -> bool {
        let own = tenant.ctx(Actor::Person(who.person));
        matches!(
            tenant
                .answers
                .ask_with(&own, text, context, &NoSteps, now)
                .await,
            Ok(ko_answer::Asked {
                outcome: Outcome::Answered(_),
                ..
            })
        )
    }

    /// One note per open disagreement an answer touches, naming who was asked to settle it.
    /// Everything is read through the view of the ctx the answer was made for.
    async fn conflict_notes(
        &self,
        tenant: &TenantRuntime,
        ctx: &TenantCtx,
        public: bool,
        ids: &[ConflictId],
    ) -> Vec<String> {
        if ids.is_empty() {
            return Vec::new();
        }
        let view = if public {
            tenant
                .graph
                .view_as(ctx, &Ref::main(), ko_answer::public_principal())
                .await
        } else {
            tenant.graph.view(ctx, &Ref::main()).await
        };
        let Ok(view) = view else {
            return Vec::new();
        };
        let mut notes = Vec::new();
        for id in ids.iter().take(3) {
            let Ok(Some(conflict)) = view.record::<Conflict>((*id).into()).await else {
                continue;
            };
            let owner = match conflict.value.owner {
                Some(p) => view
                    .record::<Person>(p.into())
                    .await
                    .ok()
                    .flatten()
                    .map(|r| r.value.display_name.clone()),
                None => None,
            };
            notes.push(conflict_note(owner.as_deref()));
        }
        notes
    }

    // ---- interviews -------------------------------------------------------------------

    /// The person's text interviews, read through their own view.
    async fn interviews_of(&self, tenant: &TenantRuntime, who: Who) -> Vec<Record<Interview>> {
        let ctx = tenant.ctx(Actor::Person(who.person));
        let Ok(view) = tenant.graph.view(&ctx, &Ref::main()).await else {
            return Vec::new();
        };
        let Ok(all) = view.records::<Interview>().await else {
            return Vec::new();
        };
        all.into_iter()
            .map(|r| r.into_inner())
            .filter(|r| r.value.interviewee == who.person && r.value.mode == InterviewMode::Text)
            .collect()
    }

    async fn active_interview(&self, tenant: &TenantRuntime, who: Who) -> Option<InterviewId> {
        self.interviews_of(tenant, who)
            .await
            .into_iter()
            .find(|r| r.value.status == InterviewStatus::Active)
            .map(|r| r.value.id)
    }

    /// The person's active interview unless they paused it ("stop", "later"): the pause is
    /// stored with the interview, so it holds across a restart and a new surface.
    async fn running_interview(&self, tenant: &TenantRuntime, who: Who) -> Option<InterviewId> {
        let id = self.active_interview(tenant, who).await?;
        let ctx = tenant.ctx(Actor::Person(who.person));
        match tenant.sessions.is_paused(&ctx, id).await {
            Ok(false) => Some(id),
            // Paused, or unreadable: not an interview turn.
            _ => None,
        }
    }

    /// One direct-message reply is one interview turn.
    async fn interview_turn(
        &self,
        tenant: &TenantRuntime,
        who: Who,
        channel: &str,
        interview: InterviewId,
        text: &str,
    ) {
        let ctx = tenant.ctx(Actor::Person(who.person));
        let now = self.clock.now();
        if is_pause_word(text) {
            match tenant.sessions.pause(&ctx, interview, now).await {
                Ok(()) => self.say(channel, None, PAUSED).await,
                Err(_) => {
                    tracing::warn!("could not pause an interview");
                    self.say(channel, None, FAILED).await;
                }
            }
            return;
        }
        let language = self
            .interviews_of(tenant, who)
            .await
            .into_iter()
            .find(|r| r.value.id == interview)
            .map_or_else(|| "en".to_owned(), |r| r.value.language);
        let _guard = self
            .conversation_lock(format!("{}:{}:interview", who.tenant, who.person))
            .await;
        match tenant
            .sessions
            .reply(&ctx, interview, text.trim(), &language, false, now)
            .await
        {
            Ok(turn) => {
                self.say_to(tenant, who.person, channel, &escape(&turn.interviewer))
                    .await;
                if turn.done {
                    self.finish_interview(tenant, &ctx, channel, interview, now)
                        .await;
                }
            }
            Err(_) => {
                tracing::warn!("an interview reply failed");
                self.say(channel, None, FAILED).await;
            }
        }
    }

    async fn finish_interview(
        &self,
        tenant: &TenantRuntime,
        ctx: &TenantCtx,
        channel: &str,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) {
        match tenant.complete_interview(ctx, interview, now).await {
            Ok(_) => self.say(channel, None, INTERVIEW_DONE).await,
            Err(_) => tracing::warn!("could not complete an interview"),
        }
    }

    /// `/interview` and scheduled invitations: starts the person's scheduled interview,
    /// resumes the running one, or (for `/interview`) starts one of their own.
    async fn begin_interview(
        &self,
        tenant: &TenantRuntime,
        who: Who,
        slack_user: &str,
        topic: &str,
        only: Option<InterviewId>,
    ) -> Result<(), SlackError> {
        let channel = self.api.open_dm(slack_user).await?;
        let ctx = tenant.ctx(Actor::Person(who.person));
        let now = self.clock.now();
        let mine: Vec<Record<Interview>> = self
            .interviews_of(tenant, who)
            .await
            .into_iter()
            .filter(|r| only.is_none_or(|id| r.value.id == id))
            .collect();

        if let Some(active) = mine
            .iter()
            .find(|r| r.value.status == InterviewStatus::Active)
        {
            // Asking for the interview again lifts a pause.
            if tenant
                .sessions
                .resume(&ctx, active.value.id, now)
                .await
                .is_err()
            {
                return Err(SlackError::Internal);
            }
            let last = self
                .last_interviewer_line(tenant, &ctx, active.value.id)
                .await;
            let text = match last {
                Some(line) => format!("Welcome back. {}", escape(&line)),
                None => "Welcome back. Tell me where we were.".to_owned(),
            };
            self.say_to(tenant, who.person, &channel, &text).await;
            return Ok(());
        }
        let scheduled = mine
            .iter()
            .filter(|r| r.value.status == InterviewStatus::Scheduled)
            .min_by_key(|r| r.value.created_at)
            .map(|r| r.value.id);
        let id = match (scheduled, only) {
            (Some(id), _) => id,
            (None, Some(_)) => return Err(SlackError::Internal),
            (None, None) => {
                let topic = if topic.is_empty() { "general" } else { topic };
                tenant
                    .sessions
                    .self_start(&ctx, topic, InterviewMode::Text, "en", now)
                    .await
                    .map_err(|_| SlackError::Internal)?
                    .value
                    .id
            }
        };
        let turn = tenant
            .sessions
            .start(&ctx, id, false, now)
            .await
            .map_err(|_| SlackError::Internal)?;
        self.say_to(tenant, who.person, &channel, &escape(&turn.interviewer))
            .await;
        if turn.done {
            self.finish_interview(tenant, &ctx, &channel, id, now).await;
        }
        Ok(())
    }

    async fn last_interviewer_line(
        &self,
        tenant: &TenantRuntime,
        ctx: &TenantCtx,
        interview: InterviewId,
    ) -> Option<String> {
        let view = tenant.graph.view(ctx, &Ref::main()).await.ok()?;
        let node = view.node(interview.into()).await.ok()??;
        node.props
            .get("transcript")?
            .as_array()?
            .iter()
            .rev()
            .find(|e| e.get("speaker").and_then(Value::as_str) == Some("interviewer"))?
            .get("text")?
            .as_str()
            .map(str::to_owned)
    }
}

fn open_conflicts(outcome: &Outcome) -> Vec<ConflictId> {
    match outcome {
        Outcome::Answered(a) => a.open_conflicts.clone(),
        _ => Vec::new(),
    }
}
