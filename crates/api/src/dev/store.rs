//! Change requests and where they are kept (specs 0097, 0220 to 0223).
//!
//! Requests are operator data, not tenant knowledge: they never enter a tenant's graph. The
//! store is a trait with two implementations that pass the same behaviour suite:
//! [`MemoryRequests`] (tests, and a server without `KO_DATABASE_URL`, where everything is lost on a
//! restart) and `PgChangeRequests` (`dev/pg.rs`, over `ko_control_pg::PgDevRequests`, migrations
//! 8 to 11: `dev_change_requests`, `dev_runs`, `dev_shape_calls`, `dev_request_events`,
//! `dev_screenshots`, `dev_canaries`, `dev_notifications`, `dev_access`, `dev_access_changes`).
//!
//! The rules live in the handlers, not in the stores: a change to a request is a closure
//! ([`Change`]) that the store runs on the row it read for update, in one step with the row's
//! events, notifications and build count. Every limit two processes could pass together (filing
//! per hour, builds at once, builds per month, checks per day) is taken in one step.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ko_auth::random_token;
use ko_control_pg::{AccessActor, AccessOutcome, BudgetScope, DevAccessChangeRow, DevAccessRow};
use ko_kernel::{PersonId, TenantId};
use serde::{Deserialize, Serialize};

/// The reason a build with no word for too long is given (C3).
pub const LOST_REASON: &str = "We lost track of this build. Try asking again.";
/// What erasing leaves as the requester's name.
pub const ERASED_NAME: &str = "Someone";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Queued,
    Dispatched,
    Failed,
    Cancelled,
    /// CI opened a draft pull request and its check passed or was not run (spec 0100).
    Opened,
    /// CI opened a draft pull request and `scripts/check.sh` failed on it.
    CheckFailed,
    /// CI refused the change (nothing to change, or the safety checks stopped the patch).
    Refused,
    /// The assistant is reading the request, or waits for answers (spec 0221).
    Shaping,
    /// A plan waits for the person's approval (spec 0221).
    Planned,
    /// The pull request is out of draft, with an engineer (spec 0222).
    InReview,
    Merged,
    Closed,
}

impl RequestStatus {
    pub const ALL: [RequestStatus; 12] = [
        Self::Queued,
        Self::Dispatched,
        Self::Failed,
        Self::Cancelled,
        Self::Opened,
        Self::CheckFailed,
        Self::Refused,
        Self::Shaping,
        Self::Planned,
        Self::InReview,
        Self::Merged,
        Self::Closed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Dispatched => "dispatched",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Opened => "opened",
            Self::CheckFailed => "check_failed",
            Self::Refused => "refused",
            Self::Shaping => "shaping",
            Self::Planned => "planned",
            Self::InReview => "in_review",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// Which files a build may change: the app's screens only, or anything the guard allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lane {
    #[default]
    Ui,
    Wide,
}

impl Lane {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ui => "ui",
            Self::Wide => "wide",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ui" => Some(Self::Ui),
            "wide" => Some(Self::Wide),
            _ => None,
        }
    }
}

/// The starting point the person picked (spec 0221).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Words,
    Looks,
    Broken,
    Idea,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Words => "words",
            Self::Looks => "looks",
            Self::Broken => "broken",
            Self::Idea => "idea",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        [Self::Words, Self::Looks, Self::Broken, Self::Idea]
            .into_iter()
            .find(|k| k.as_str() == s)
    }
}

/// Whether CI starts by itself on the pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiStart {
    WillRun,
    NeedsAPush,
}

impl CiStart {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WillRun => "will_run",
            Self::NeedsAPush => "needs_a_push",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "will_run" => Some(Self::WillRun),
            "needs_a_push" => Some(Self::NeedsAPush),
            _ => None,
        }
    }
}

/// The part of the app the person pointed at (C7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pointed {
    pub route: String,
    pub label: Option<String>,
    pub role: Option<String>,
    pub component: Option<String>,
    pub text: Option<String>,
    pub viewport: Viewport,
    pub theme: Theme,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
    NotChecked,
}

/// The plan of a request (C7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub summary: String,
    pub will_change: Vec<String>,
    pub will_not_change: Vec<String>,
    pub screens: Vec<String>,
    pub outside_ui: bool,
    pub confidence: Confidence,
    pub confidence_why: String,
    pub edited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub text: String,
    pub answer: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShapeState {
    Thinking,
    Questions,
    Plan,
    Failed,
}

/// The shape step of a request (C7). `started_at` and `version` are the server's own: when the
/// current check began (a check older than three minutes reads as failed) and which version of
/// the request it is for (a reply for an older version is dropped). Neither is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shape {
    pub state: ShapeState,
    pub questions: Vec<Question>,
    pub plan: Option<Plan>,
    pub rounds: u32,
    pub error: Option<String>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub version: u32,
}

/// The PNG a person attached. `Debug` shows its size only.
#[derive(Clone, PartialEq, Eq)]
pub struct Screenshot(pub Arc<Vec<u8>>);

impl std::fmt::Debug for Screenshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Screenshot({} bytes)", self.0.len())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChangeRequest {
    /// `cr_` and 128 random bits.
    pub id: String,
    pub tenant: TenantId,
    pub person: PersonId,
    pub title: String,
    pub description: String,
    pub route: Option<String>,
    /// Set on filing; a stored request read back keeps only `has_screenshot`.
    pub screenshot: Option<Screenshot>,
    pub has_screenshot: bool,
    pub status: RequestStatus,
    /// Fixed text that is safe to show (C3).
    pub reason: Option<String>,
    pub branch: Option<String>,
    pub pull_request_url: Option<String>,
    pub canary_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    // 0220
    pub lane: Lane,
    pub iteration: u32,
    pub run_url: Option<String>,
    pub ci: Option<CiStart>,
    /// The requester's display name at filing ("Someone" when they had none or were erased).
    pub requester_name: String,
    pub requester_slug: String,
    /// Normalised; the key of their notifications. Never returned by a route.
    pub requester_email: String,
    pub dispatched_at: Option<DateTime<Utc>>,
    // 0221
    pub kind: Option<Kind>,
    pub pointed: Option<Pointed>,
    pub shape: Option<Shape>,
    pub approved_at: Option<DateTime<Utc>>,
    // 0222
    /// `true`: "Looks good" was pressed and the pull request is not yet out of draft.
    pub handoff: bool,
    /// The newest "Ask for a change" message, sent with the revise dispatch.
    pub follow_up: Option<String>,
}

/// How many requests one person may file in a span of time.
#[derive(Debug, Clone, Copy)]
pub struct RateWindow {
    pub max: usize,
    pub span: Duration,
    pub now: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RequestsError {
    #[error("too many change requests")]
    RateLimited { retry_at: DateTime<Utc> },
    #[error("no such change request")]
    NotFound,
    #[error("the change request is {0:?}")]
    WrongState(RequestStatus),
    #[error("the change request store is unavailable")]
    Unavailable,
    /// A canary id is already held by another request (spec 0100).
    #[error("that canary id belongs to another change request")]
    CanaryTaken,
    /// A counted build would pass a monthly cap (C5).
    #[error("the monthly builds are used up")]
    BudgetSpent(BudgetScope),
    /// A conflict the handler names: 409 with this code and message.
    #[error("{message}")]
    Conflict {
        code: &'static str,
        message: &'static str,
    },
    /// A body that does not fit: 422 `invalid_result` with this message.
    #[error("{0}")]
    InvalidResult(&'static str),
}

/// What CI reported for a request (spec 0100), already validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultReport {
    pub status: RequestStatus,
    pub reason: Option<String>,
    pub branch: Option<String>,
    pub pull_request_url: Option<String>,
    pub canary_id: Option<String>,
}

/// Whether a report changed the record.
#[derive(Debug, Clone, PartialEq)]
pub enum Reported {
    Applied(ChangeRequest),
    Unchanged(ChangeRequest),
}

/// What happened to a request (C8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Filed,
    QuestionsAsked,
    Answered,
    PlanReady,
    PlanEdited,
    Approved,
    LaneWidened,
    LaneNarrowed,
    BuildStarted,
    Built,
    BuiltWithProblems,
    NotBuilt,
    Failed,
    PreviewReady,
    ChangeAsked,
    LooksGood,
    ReadyForReview,
    Shipped,
    NotShipped,
    Cancelled,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Filed => "filed",
            Self::QuestionsAsked => "questions_asked",
            Self::Answered => "answered",
            Self::PlanReady => "plan_ready",
            Self::PlanEdited => "plan_edited",
            Self::Approved => "approved",
            Self::LaneWidened => "lane_widened",
            Self::LaneNarrowed => "lane_narrowed",
            Self::BuildStarted => "build_started",
            Self::Built => "built",
            Self::BuiltWithProblems => "built_with_problems",
            Self::NotBuilt => "not_built",
            Self::Failed => "failed",
            Self::PreviewReady => "preview_ready",
            Self::ChangeAsked => "change_asked",
            Self::LooksGood => "looks_good",
            Self::ReadyForReview => "ready_for_review",
            Self::Shipped => "shipped",
            Self::NotShipped => "not_shipped",
            Self::Cancelled => "cancelled",
        }
    }
}

/// One stored event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub at: DateTime<Utc>,
    pub kind: String,
    pub iteration: u32,
    pub text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationKind {
    ReadyToTry,
    NeedsYou,
    Shipped,
    NotShipped,
    ReadyForReview,
}

impl NotificationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadyToTry => "ready_to_try",
            Self::NeedsYou => "needs_you",
            Self::Shipped => "shipped",
            Self::NotShipped => "not_shipped",
            Self::ReadyForReview => "ready_for_review",
        }
    }
}

/// A notification to write, to one address in one workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notify {
    pub kind: NotificationKind,
    pub tenant_slug: String,
    pub email: String,
}

/// One stored notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub id: String,
    pub kind: String,
    pub request_id: String,
    pub title: String,
    pub at: DateTime<Utc>,
    pub read: bool,
}

/// What a change does beside the row, in the same step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effects {
    pub events: Vec<(EventKind, Option<String>)>,
    pub notify: Vec<Notify>,
    /// Count a build of this kind (`build` or `revise`) against the [`Budget`].
    pub count_run: Option<&'static str>,
    /// Give back the newest build counted for the request.
    pub give_back_run: bool,
    /// Delete the request's pictures and bundle records (merged or closed).
    pub drop_files: bool,
}

impl Effects {
    pub fn event(kind: EventKind) -> Self {
        Self {
            events: vec![(kind, None)],
            ..Self::default()
        }
    }
}

/// A change to one request: `Ok(Some(effects))` writes the row as the closure left it, with the
/// effects; `Ok(None)` writes nothing; `Err` refuses and writes nothing.
pub type Change<'a> =
    &'a mut (dyn FnMut(&mut ChangeRequest) -> Result<Option<Effects>, RequestsError> + Send);

/// The caps a counted build must stay under (C5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub person_limit: u32,
    pub everyone_limit: u32,
    pub month_start: DateTime<Utc>,
}

/// What [`ChangeRequests::update`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Updated {
    pub row: ChangeRequest,
    pub written: bool,
    /// Bundle records dropped with `drop_files`: their directories are the caller's to delete.
    pub dropped_canaries: Vec<String>,
    /// The notifications written (to be mailed).
    pub notified: Vec<Notify>,
}

/// What [`ChangeRequests::claim`] did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Claimed {
    pub lost: Vec<ChangeRequest>,
    pub started: Vec<ChangeRequest>,
}

/// Builds counted this month and running now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub person: u32,
    pub everyone: u32,
    pub running: u32,
}

/// A stored bundle and the status of its request (`None`: the request is gone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCanary {
    pub canary_id: String,
    pub request_id: String,
    pub status: Option<RequestStatus>,
}

#[async_trait]
pub trait ChangeRequests: Send + Sync {
    /// Whether requests survive a restart.
    fn persistent(&self) -> bool {
        false
    }

    /// Stores a new request unless the person already filed `window.max` within the window
    /// (cancelled and failed ones count), with its first events. Check and insert are one step.
    async fn insert(
        &self,
        request: ChangeRequest,
        window: RateWindow,
        events: Vec<EventKind>,
    ) -> Result<(), RequestsError>;

    /// Any person's request by id; the caller checks who may see it.
    async fn get(&self, id: &str) -> Result<ChangeRequest, RequestsError>;

    /// Newest first, at most `limit`: one person's (`Some`) or everyone's.
    async fn list(
        &self,
        owner: Option<(TenantId, PersonId)>,
        limit: usize,
    ) -> Result<Vec<ChangeRequest>, RequestsError>;

    /// The person's own request that holds `canary_id`, if any (spec 0100).
    async fn with_canary(
        &self,
        tenant: TenantId,
        person: PersonId,
        canary_id: &str,
    ) -> Result<Option<ChangeRequest>, RequestsError>;

    /// Runs `change` on request `id` and writes the result with its effects in one step. A
    /// counted build is first checked against `budget`. A canary id held by another request is
    /// `CanaryTaken`.
    async fn update(
        &self,
        id: &str,
        budget: Option<Budget>,
        now: DateTime<Utc>,
        change: Change<'_>,
    ) -> Result<Updated, RequestsError>;

    /// Marks builds dispatched before `stale_before` as failed ([`LOST_REASON`], an event and a
    /// `needs_you` notification), then moves the oldest approved queued requests to dispatched
    /// while fewer than `max_running` are. One step.
    async fn claim(
        &self,
        max_running: u32,
        stale_before: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Claimed, RequestsError>;

    /// Builds counted since `month_start` by `person` and by everyone, and builds running.
    async fn counts(
        &self,
        person: PersonId,
        month_start: DateTime<Utc>,
    ) -> Result<Counts, RequestsError>;

    /// Builds counted since `since` for requests filed by this address in this workspace.
    async fn runs_for_address(
        &self,
        tenant_slug: &str,
        email: &str,
        since: DateTime<Utc>,
    ) -> Result<u32, RequestsError>;

    async fn events(&self, id: &str) -> Result<Vec<Event>, RequestsError>;

    /// The unread count and the newest `limit` notifications of an address in a workspace.
    async fn notifications(
        &self,
        tenant_slug: &str,
        email: &str,
        limit: usize,
    ) -> Result<(u32, Vec<Notification>), RequestsError>;

    /// Marks the given notifications (or all) read; the unread count after.
    async fn mark_read(
        &self,
        tenant_slug: &str,
        email: &str,
        ids: Option<Vec<String>>,
        now: DateTime<Utc>,
    ) -> Result<u32, RequestsError>;

    async fn put_screenshot(
        &self,
        id: &str,
        which: &str,
        iteration: u32,
        png: Vec<u8>,
        now: DateTime<Utc>,
    ) -> Result<(), RequestsError>;

    async fn screenshot(
        &self,
        id: &str,
        which: &str,
    ) -> Result<Option<(u32, Vec<u8>)>, RequestsError>;

    /// The tries the stored (before, after) pictures are of.
    async fn screenshot_tries(&self, id: &str)
    -> Result<(Option<u32>, Option<u32>), RequestsError>;

    /// Records a stored bundle; false when already recorded.
    async fn add_canary(
        &self,
        canary_id: &str,
        request_id: &str,
        bytes: u64,
        now: DateTime<Utc>,
    ) -> Result<bool, RequestsError>;

    /// Every stored bundle, oldest first.
    async fn canaries(&self) -> Result<Vec<StoredCanary>, RequestsError>;

    async fn delete_canary(&self, canary_id: &str) -> Result<(), RequestsError>;

    /// Takes one assistant check unless `limit` were taken since `day_start`. One step.
    async fn take_shape_call(
        &self,
        tenant: TenantId,
        person: PersonId,
        limit: u32,
        day_start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool, RequestsError>;

    async fn shape_calls(
        &self,
        person: PersonId,
        day_start: DateTime<Utc>,
    ) -> Result<u32, RequestsError>;

    /// Erasing a person: the requester name ([`ERASED_NAME`]) and address on their requests are
    /// blanked and their notifications deleted. The number of requests changed.
    async fn erase_person(&self, tenant: TenantId, person: PersonId) -> Result<u64, RequestsError>;

    /// A person's address changed from `from` to `to` in the workspace `tenant_slug` (spec 0237):
    /// their requests, notifications and entry in the in-app access list follow them. An entry
    /// `to` already has is kept. The change log of the list is history and stays. Idempotent.
    async fn move_address(
        &self,
        tenant_slug: &str,
        from: &str,
        to: &str,
    ) -> Result<(), RequestsError>;

    // ---- the in-app access list (spec 0223)

    async fn access_list(&self) -> Result<Vec<DevAccessRow>, RequestsError>;
    async fn access_find(
        &self,
        tenant_slug: &str,
        email: &str,
    ) -> Result<Option<DevAccessRow>, RequestsError>;
    async fn access_add(
        &self,
        entry: DevAccessRow,
        who: AccessActor,
    ) -> Result<AccessOutcome, RequestsError>;
    async fn access_update(
        &self,
        id: &str,
        role: Option<String>,
        runs: Option<Option<i32>>,
        who: AccessActor,
    ) -> Result<AccessOutcome, RequestsError>;
    async fn access_remove(
        &self,
        id: &str,
        who: AccessActor,
    ) -> Result<AccessOutcome, RequestsError>;
    async fn access_changes(&self, limit: usize) -> Result<Vec<DevAccessChangeRow>, RequestsError>;
}

fn new_id(prefix: &str) -> Result<String, RequestsError> {
    random_token(16)
        .map(|t| format!("{prefix}{t}"))
        .ok_or(RequestsError::Unavailable)
}

#[derive(Debug, Clone)]
struct Run {
    request_id: String,
    person: PersonId,
    counted_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct StoredNotification {
    n: Notification,
    tenant_slug: String,
    email: String,
}

#[derive(Default)]
struct Mem {
    rows: Vec<ChangeRequest>,
    runs: Vec<Run>,
    events: Vec<(String, Event)>,
    notifications: Vec<StoredNotification>,
    screenshots: HashMap<(String, String), (u32, Vec<u8>)>,
    canaries: Vec<(String, String)>,
    shape_calls: Vec<(PersonId, DateTime<Utc>)>,
    access: Vec<DevAccessRow>,
    changes: Vec<DevAccessChangeRow>,
}

/// In-process store.
#[derive(Default)]
pub struct MemoryRequests {
    mem: Mutex<Mem>,
}

impl std::fmt::Debug for MemoryRequests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MemoryRequests")
    }
}

impl MemoryRequests {
    pub fn new() -> Self {
        Self::default()
    }

    fn mem(&self) -> MutexGuard<'_, Mem> {
        self.mem.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Mem {
    fn add_events(
        &mut self,
        id: &str,
        iteration: u32,
        events: &[(EventKind, Option<String>)],
        at: DateTime<Utc>,
    ) {
        for (kind, text) in events {
            self.events.push((
                id.to_owned(),
                Event {
                    at,
                    kind: kind.as_str().to_owned(),
                    iteration,
                    text: text.clone(),
                },
            ));
        }
    }

    fn add_notifications(
        &mut self,
        id: &str,
        title: &str,
        notify: &[Notify],
        at: DateTime<Utc>,
    ) -> Result<(), RequestsError> {
        for n in notify {
            self.notifications.push(StoredNotification {
                n: Notification {
                    id: new_id("dn_")?,
                    kind: n.kind.as_str().to_owned(),
                    request_id: id.to_owned(),
                    title: title.to_owned(),
                    at,
                    read: false,
                },
                tenant_slug: n.tenant_slug.clone(),
                email: n.email.clone(),
            });
        }
        Ok(())
    }

    fn runs_since(&self, person: Option<PersonId>, since: DateTime<Utc>) -> u32 {
        self.runs
            .iter()
            .filter(|r| r.counted_at >= since && person.is_none_or(|p| r.person == p))
            .count() as u32
    }

    fn change(
        &mut self,
        who: &AccessActor,
        action: &str,
        before: Option<&DevAccessRow>,
        after: Option<&DevAccessRow>,
    ) -> Result<DevAccessChangeRow, RequestsError> {
        let subject = after.or(before).ok_or(RequestsError::Unavailable)?;
        let change = DevAccessChangeRow {
            id: new_id("dc_")?,
            at: who.at,
            by_email: who.by_email.clone(),
            by_tenant_slug: who.by_tenant_slug.clone(),
            action: action.to_owned(),
            tenant_slug: subject.tenant_slug.clone(),
            email: subject.email.clone(),
            role_before: before.map(|b| b.role.clone()),
            role: after.map(|a| a.role.clone()),
            monthly_runs_before: before.and_then(|b| b.monthly_runs),
            monthly_runs: after.and_then(|a| a.monthly_runs),
        };
        self.changes.push(change.clone());
        Ok(change)
    }
}

/// A stored copy without the screenshot bytes, as a database read gives it.
fn stored(r: &ChangeRequest) -> ChangeRequest {
    let mut c = r.clone();
    c.screenshot = None;
    c
}

#[async_trait]
impl ChangeRequests for MemoryRequests {
    async fn insert(
        &self,
        request: ChangeRequest,
        window: RateWindow,
        events: Vec<EventKind>,
    ) -> Result<(), RequestsError> {
        let mut mem = self.mem();
        let since = window.now - window.span;
        let mut recent: Vec<DateTime<Utc>> = mem
            .rows
            .iter()
            .filter(|r| r.tenant == request.tenant && r.person == request.person)
            .map(|r| r.created_at)
            .filter(|at| *at > since)
            .collect();
        if recent.len() >= window.max {
            // The limit lifts when enough of the window's oldest requests have aged out.
            recent.sort();
            let index = recent.len() - window.max;
            let retry_at = recent
                .get(index)
                .map_or(window.now + window.span, |at| *at + window.span);
            return Err(RequestsError::RateLimited { retry_at });
        }
        let events: Vec<_> = events.into_iter().map(|k| (k, None)).collect();
        mem.add_events(&request.id, request.iteration, &events, request.created_at);
        let mut row = request;
        row.has_screenshot = row.screenshot.is_some();
        mem.rows.push(row);
        Ok(())
    }

    async fn get(&self, id: &str) -> Result<ChangeRequest, RequestsError> {
        self.mem()
            .rows
            .iter()
            .find(|r| r.id == id)
            .map(stored)
            .ok_or(RequestsError::NotFound)
    }

    async fn list(
        &self,
        owner: Option<(TenantId, PersonId)>,
        limit: usize,
    ) -> Result<Vec<ChangeRequest>, RequestsError> {
        Ok(self
            .mem()
            .rows
            .iter()
            .rev()
            .filter(|r| owner.is_none_or(|(t, p)| r.tenant == t && r.person == p))
            .take(limit)
            .map(stored)
            .collect())
    }

    async fn with_canary(
        &self,
        tenant: TenantId,
        person: PersonId,
        canary_id: &str,
    ) -> Result<Option<ChangeRequest>, RequestsError> {
        Ok(self
            .mem()
            .rows
            .iter()
            .find(|r| {
                r.tenant == tenant
                    && r.person == person
                    && r.canary_id.as_deref() == Some(canary_id)
            })
            .map(stored))
    }

    async fn update(
        &self,
        id: &str,
        budget: Option<Budget>,
        now: DateTime<Utc>,
        change: Change<'_>,
    ) -> Result<Updated, RequestsError> {
        let mut mem = self.mem();
        let index = mem
            .rows
            .iter()
            .position(|r| r.id == id)
            .ok_or(RequestsError::NotFound)?;
        let mut row = stored(&mem.rows[index]);
        let Some(effects) = change(&mut row)? else {
            return Ok(Updated {
                row,
                written: false,
                dropped_canaries: Vec::new(),
                notified: Vec::new(),
            });
        };
        if let Some(canary) = &row.canary_id
            && mem
                .rows
                .iter()
                .any(|r| r.id != id && r.canary_id.as_ref() == Some(canary))
        {
            return Err(RequestsError::CanaryTaken);
        }
        if effects.count_run.is_some() {
            if let Some(b) = budget {
                if mem.runs_since(Some(row.person), b.month_start) >= b.person_limit {
                    return Err(RequestsError::BudgetSpent(BudgetScope::Person));
                }
                if mem.runs_since(None, b.month_start) >= b.everyone_limit {
                    return Err(RequestsError::BudgetSpent(BudgetScope::Everyone));
                }
            }
            mem.runs.push(Run {
                request_id: row.id.clone(),
                person: row.person,
                counted_at: now,
            });
        }
        if effects.give_back_run
            && let Some(i) = mem.runs.iter().rposition(|r| r.request_id == row.id)
        {
            mem.runs.remove(i);
        }
        mem.add_events(&row.id, row.iteration, &effects.events, now);
        mem.add_notifications(&row.id, &row.title, &effects.notify, now)?;
        let mut dropped = Vec::new();
        if effects.drop_files {
            mem.screenshots.retain(|(rid, _), _| rid != &row.id);
            mem.canaries.retain(|(c, rid)| {
                if rid == &row.id {
                    dropped.push(c.clone());
                    false
                } else {
                    true
                }
            });
        }
        let mut written = row.clone();
        written.screenshot = mem.rows[index].screenshot.clone();
        mem.rows[index] = written;
        Ok(Updated {
            row,
            written: true,
            dropped_canaries: dropped,
            notified: effects.notify,
        })
    }

    async fn claim(
        &self,
        max_running: u32,
        stale_before: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Claimed, RequestsError> {
        let mut mem = self.mem();
        let mut lost = Vec::new();
        for r in mem.rows.iter_mut() {
            if r.status == RequestStatus::Dispatched
                && r.dispatched_at.is_some_and(|at| at < stale_before)
            {
                r.status = RequestStatus::Failed;
                r.reason = Some(LOST_REASON.to_owned());
                r.updated_at = now;
                r.dispatched_at = None;
                lost.push(stored(r));
            }
        }
        for r in &lost {
            mem.add_events(&r.id, r.iteration, &[(EventKind::Failed, None)], now);
            if r.requester_email.is_empty() {
                continue;
            }
            mem.add_notifications(
                &r.id,
                &r.title,
                &[Notify {
                    kind: NotificationKind::NeedsYou,
                    tenant_slug: r.requester_slug.clone(),
                    email: r.requester_email.clone(),
                }],
                now,
            )?;
        }
        let running = mem
            .rows
            .iter()
            .filter(|r| r.status == RequestStatus::Dispatched)
            .count() as u32;
        let free = max_running.saturating_sub(running) as usize;
        let mut waiting: Vec<usize> = (0..mem.rows.len())
            .filter(|i| mem.rows[*i].status == RequestStatus::Queued)
            .collect();
        waiting.sort_by(|a, b| {
            let (a, b) = (&mem.rows[*a], &mem.rows[*b]);
            (a.approved_at.is_none(), a.approved_at, a.created_at, &a.id).cmp(&(
                b.approved_at.is_none(),
                b.approved_at,
                b.created_at,
                &b.id,
            ))
        });
        let mut started = Vec::new();
        for i in waiting.into_iter().take(free) {
            let r = &mut mem.rows[i];
            r.status = RequestStatus::Dispatched;
            r.dispatched_at = Some(now);
            r.updated_at = now;
            started.push(stored(r));
        }
        for r in &started {
            mem.add_events(&r.id, r.iteration, &[(EventKind::BuildStarted, None)], now);
        }
        Ok(Claimed { lost, started })
    }

    async fn counts(
        &self,
        person: PersonId,
        month_start: DateTime<Utc>,
    ) -> Result<Counts, RequestsError> {
        let mem = self.mem();
        Ok(Counts {
            person: mem.runs_since(Some(person), month_start),
            everyone: mem.runs_since(None, month_start),
            running: mem
                .rows
                .iter()
                .filter(|r| r.status == RequestStatus::Dispatched)
                .count() as u32,
        })
    }

    async fn runs_for_address(
        &self,
        tenant_slug: &str,
        email: &str,
        since: DateTime<Utc>,
    ) -> Result<u32, RequestsError> {
        let mem = self.mem();
        Ok(mem
            .runs
            .iter()
            .filter(|run| {
                run.counted_at >= since
                    && mem.rows.iter().any(|r| {
                        r.id == run.request_id
                            && r.requester_slug == tenant_slug
                            && r.requester_email == email
                    })
            })
            .count() as u32)
    }

    async fn events(&self, id: &str) -> Result<Vec<Event>, RequestsError> {
        Ok(self
            .mem()
            .events
            .iter()
            .filter(|(rid, _)| rid == id)
            .map(|(_, e)| e.clone())
            .collect())
    }

    async fn notifications(
        &self,
        tenant_slug: &str,
        email: &str,
        limit: usize,
    ) -> Result<(u32, Vec<Notification>), RequestsError> {
        let mem = self.mem();
        let mine: Vec<&StoredNotification> = mem
            .notifications
            .iter()
            .filter(|n| n.tenant_slug == tenant_slug && n.email == email)
            .collect();
        let unread = mine.iter().filter(|n| !n.n.read).count() as u32;
        let mut items: Vec<(usize, Notification)> =
            mine.iter().map(|n| n.n.clone()).enumerate().collect();
        items.sort_by(|(ai, a), (bi, b)| b.at.cmp(&a.at).then(bi.cmp(ai)));
        Ok((
            unread,
            items.into_iter().take(limit).map(|(_, n)| n).collect(),
        ))
    }

    async fn mark_read(
        &self,
        tenant_slug: &str,
        email: &str,
        ids: Option<Vec<String>>,
        _now: DateTime<Utc>,
    ) -> Result<u32, RequestsError> {
        let mut mem = self.mem();
        let mut unread = 0;
        for n in mem
            .notifications
            .iter_mut()
            .filter(|n| n.tenant_slug == tenant_slug && n.email == email)
        {
            if ids.as_ref().is_none_or(|ids| ids.contains(&n.n.id)) {
                n.n.read = true;
            }
            if !n.n.read {
                unread += 1;
            }
        }
        Ok(unread)
    }

    async fn put_screenshot(
        &self,
        id: &str,
        which: &str,
        iteration: u32,
        png: Vec<u8>,
        _now: DateTime<Utc>,
    ) -> Result<(), RequestsError> {
        self.mem()
            .screenshots
            .insert((id.to_owned(), which.to_owned()), (iteration, png));
        Ok(())
    }

    async fn screenshot(
        &self,
        id: &str,
        which: &str,
    ) -> Result<Option<(u32, Vec<u8>)>, RequestsError> {
        Ok(self
            .mem()
            .screenshots
            .get(&(id.to_owned(), which.to_owned()))
            .cloned())
    }

    async fn screenshot_tries(
        &self,
        id: &str,
    ) -> Result<(Option<u32>, Option<u32>), RequestsError> {
        let mem = self.mem();
        let get = |w: &str| {
            mem.screenshots
                .get(&(id.to_owned(), w.to_owned()))
                .map(|s| s.0)
        };
        Ok((get("before"), get("after")))
    }

    async fn add_canary(
        &self,
        canary_id: &str,
        request_id: &str,
        _bytes: u64,
        _now: DateTime<Utc>,
    ) -> Result<bool, RequestsError> {
        let mut mem = self.mem();
        if mem.canaries.iter().any(|(c, _)| c == canary_id) {
            return Ok(false);
        }
        mem.canaries
            .push((canary_id.to_owned(), request_id.to_owned()));
        Ok(true)
    }

    async fn canaries(&self) -> Result<Vec<StoredCanary>, RequestsError> {
        let mem = self.mem();
        Ok(mem
            .canaries
            .iter()
            .map(|(c, rid)| StoredCanary {
                canary_id: c.clone(),
                request_id: rid.clone(),
                status: mem.rows.iter().find(|r| &r.id == rid).map(|r| r.status),
            })
            .collect())
    }

    async fn delete_canary(&self, canary_id: &str) -> Result<(), RequestsError> {
        self.mem().canaries.retain(|(c, _)| c != canary_id);
        Ok(())
    }

    async fn take_shape_call(
        &self,
        _tenant: TenantId,
        person: PersonId,
        limit: u32,
        day_start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool, RequestsError> {
        let mut mem = self.mem();
        let n = mem
            .shape_calls
            .iter()
            .filter(|(p, at)| *p == person && *at >= day_start)
            .count() as u32;
        if n >= limit {
            return Ok(false);
        }
        mem.shape_calls.push((person, now));
        Ok(true)
    }

    async fn shape_calls(
        &self,
        person: PersonId,
        day_start: DateTime<Utc>,
    ) -> Result<u32, RequestsError> {
        Ok(self
            .mem()
            .shape_calls
            .iter()
            .filter(|(p, at)| *p == person && *at >= day_start)
            .count() as u32)
    }

    async fn erase_person(&self, tenant: TenantId, person: PersonId) -> Result<u64, RequestsError> {
        let mut mem = self.mem();
        let keys: Vec<(String, String)> = mem
            .rows
            .iter()
            .filter(|r| r.tenant == tenant && r.person == person && !r.requester_email.is_empty())
            .map(|r| (r.requester_slug.clone(), r.requester_email.clone()))
            .collect();
        mem.notifications
            .retain(|n| !keys.contains(&(n.tenant_slug.clone(), n.email.clone())));
        let mut changed = 0;
        for r in mem
            .rows
            .iter_mut()
            .filter(|r| r.tenant == tenant && r.person == person)
        {
            ERASED_NAME.clone_into(&mut r.requester_name);
            r.requester_email.clear();
            changed += 1;
        }
        Ok(changed)
    }

    async fn move_address(
        &self,
        tenant_slug: &str,
        from: &str,
        to: &str,
    ) -> Result<(), RequestsError> {
        let mut mem = self.mem();
        for r in &mut mem.rows {
            if r.requester_slug == tenant_slug && r.requester_email == from {
                to.clone_into(&mut r.requester_email);
            }
        }
        for n in &mut mem.notifications {
            if n.tenant_slug == tenant_slug && n.email == from {
                to.clone_into(&mut n.email);
            }
        }
        let listed =
            |a: &DevAccessRow, email: &str| a.tenant_slug == tenant_slug && a.email == email;
        if !mem.access.iter().any(|a| listed(a, to)) {
            for a in &mut mem.access {
                if listed(a, from) {
                    to.clone_into(&mut a.email);
                }
            }
        }
        Ok(())
    }

    async fn access_list(&self) -> Result<Vec<DevAccessRow>, RequestsError> {
        let mut rows = self.mem().access.clone();
        rows.sort_by(|a, b| (&a.tenant_slug, &a.email).cmp(&(&b.tenant_slug, &b.email)));
        Ok(rows)
    }

    async fn access_find(
        &self,
        tenant_slug: &str,
        email: &str,
    ) -> Result<Option<DevAccessRow>, RequestsError> {
        Ok(self
            .mem()
            .access
            .iter()
            .find(|a| a.tenant_slug == tenant_slug && a.email == email)
            .cloned())
    }

    async fn access_add(
        &self,
        entry: DevAccessRow,
        who: AccessActor,
    ) -> Result<AccessOutcome, RequestsError> {
        let mut mem = self.mem();
        if mem
            .access
            .iter()
            .any(|a| a.tenant_slug == entry.tenant_slug && a.email == entry.email)
        {
            return Ok(AccessOutcome::AlreadyListed);
        }
        let change = mem.change(&who, "added", None, Some(&entry))?;
        mem.access.push(entry.clone());
        Ok(AccessOutcome::Done {
            before: None,
            after: Some(entry),
            change,
        })
    }

    async fn access_update(
        &self,
        id: &str,
        role: Option<String>,
        runs: Option<Option<i32>>,
        who: AccessActor,
    ) -> Result<AccessOutcome, RequestsError> {
        let mut mem = self.mem();
        let Some(i) = mem.access.iter().position(|a| a.id == id) else {
            return Ok(AccessOutcome::NotFound);
        };
        let before = mem.access[i].clone();
        let mut after = before.clone();
        if let Some(r) = role {
            after.role = r;
        }
        if let Some(n) = runs {
            after.monthly_runs = n;
        }
        if after.role == before.role && after.monthly_runs == before.monthly_runs {
            return Ok(AccessOutcome::Unchanged(before));
        }
        after.updated_at = who.at;
        let change = mem.change(&who, "changed", Some(&before), Some(&after))?;
        mem.access[i] = after.clone();
        Ok(AccessOutcome::Done {
            before: Some(before),
            after: Some(after),
            change,
        })
    }

    async fn access_remove(
        &self,
        id: &str,
        who: AccessActor,
    ) -> Result<AccessOutcome, RequestsError> {
        let mut mem = self.mem();
        let Some(i) = mem.access.iter().position(|a| a.id == id) else {
            return Ok(AccessOutcome::NotFound);
        };
        let before = mem.access.remove(i);
        let change = mem.change(&who, "removed", Some(&before), None)?;
        Ok(AccessOutcome::Done {
            before: Some(before),
            after: None,
            change,
        })
    }

    async fn access_changes(&self, limit: usize) -> Result<Vec<DevAccessChangeRow>, RequestsError> {
        let mem = self.mem();
        let mut rows: Vec<(usize, DevAccessChangeRow)> =
            mem.changes.iter().cloned().enumerate().collect();
        rows.sort_by(|(ai, a), (bi, b)| b.at.cmp(&a.at).then(bi.cmp(ai)));
        Ok(rows.into_iter().take(limit).map(|(_, c)| c).collect())
    }
}
