//! Which claims a subject has, carried from run to run (spec 0161).
//!
//! The conflict check of a new claim looks at the claims about every subject linked to the
//! claim's own subject. That used to be one `nodes_by_prop(Claim, "subject", ..)` per linked
//! subject and per new claim, none of them repeated within a run, hundreds for a group of saves.
//! The claims of a subject change rarely, so the engine keeps, per tenant, for each subject it
//! has read, the ids of its claims and whether each is an eligible one (an active fact), and
//! brings that up to the head of a later run from the log: the nodes the commits in between
//! changed are read at the head (one `get_nodes`), and each claim among them is taken out of
//! the set and put back under its subject. When the log cannot say (a merge, a gap, too many
//! nodes) the memory is dropped and read again, subject by subject, as before.
//!
//! What is kept is ids and one flag, never a record: the records a check needs are read at the
//! run's head, so nothing erasable stays in memory and a run never shows an older text than
//! the store holds. The memory is per tenant; [`Carry::forget_tenant`] drops it. A tenant over
//! [`MAX_SUBJECTS`] subjects or [`MAX_CLAIMS`] claims keeps no more: the rest are read per subject.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Mutex;

use ko_kernel::{Claim, ClaimId, CommitId, KernelType, NodeId, Record, TenantCtx, TenantId};
use ko_store::{Ref, Store};

use crate::{ConflictError, eligible};

/// Subjects with claims kept per tenant at most.
pub(crate) const MAX_SUBJECTS: usize = 50_000;
/// Subjects without claims kept per tenant at most.
pub(crate) const MAX_EMPTY: usize = 500_000;
/// Claims kept per tenant at most.
pub(crate) const MAX_CLAIMS: usize = 200_000;
/// Commits walked back from the head at most.
const MAX_COMMITS: usize = 64;
/// Changed nodes read at most.
const MAX_NODES: usize = 256;

/// What the engine carries between runs, per tenant.
#[derive(Default)]
pub(crate) struct Carry {
    kept: Mutex<BTreeMap<TenantId, Kept>>,
}

impl Carry {
    /// Drops what is kept for `tenant`.
    pub(crate) fn forget_tenant(&self, tenant: TenantId) {
        self.kept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&tenant);
    }

    /// Takes the memory of `tenant` out (no lock is held across an await; a concurrent run
    /// meanwhile finds none and starts its own).
    pub(crate) fn take(&self, tenant: TenantId) -> Option<Kept> {
        self.kept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&tenant)
    }

    pub(crate) fn put(&self, tenant: TenantId, kept: Kept) {
        self.kept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(tenant, kept);
    }
}

/// No claims.
static NONE: BTreeMap<ClaimId, bool> = BTreeMap::new();

/// The claims of the subjects read so far, at `head`.
pub(crate) struct Kept {
    head: CommitId,
    /// Subject to its claims (at least one), each with whether it is eligible (an active fact).
    subjects: HashMap<NodeId, BTreeMap<ClaimId, bool>>,
    /// Nodes known to be the subject of no claim. Most nodes linked to a subject are such: the
    /// sources and claims made about it.
    empty: HashSet<NodeId>,
    /// Claim to its subject, for the claims in `subjects`.
    subject_of: HashMap<ClaimId, NodeId>,
}

impl Kept {
    pub(crate) fn new(head: CommitId) -> Self {
        Self {
            head,
            subjects: HashMap::new(),
            empty: HashSet::new(),
            subject_of: HashMap::new(),
        }
    }

    pub(crate) fn head_is(&self, head: &CommitId) -> bool {
        self.head == *head
    }

    /// The claims of `subject` with their eligibility, if this memory knows the subject.
    pub(crate) fn claims_of(&self, subject: NodeId) -> Option<&BTreeMap<ClaimId, bool>> {
        match self.subjects.get(&subject) {
            Some(claims) => Some(claims),
            None => self.empty.contains(&subject).then_some(&NONE),
        }
    }

    fn knows(&self, subject: NodeId) -> bool {
        self.subjects.contains_key(&subject) || self.empty.contains(&subject)
    }

    /// Keeps the claims of `subject` (read at this memory's head), if there is room.
    pub(crate) fn track(&mut self, subject: NodeId, claims: BTreeMap<ClaimId, bool>) {
        if self.knows(subject) {
            return;
        }
        if claims.is_empty() {
            if self.empty.len() < MAX_EMPTY {
                self.empty.insert(subject);
            }
            return;
        }
        if self.subjects.len() >= MAX_SUBJECTS || self.subject_of.len() + claims.len() > MAX_CLAIMS
        {
            return;
        }
        for id in claims.keys() {
            self.subject_of.insert(*id, subject);
        }
        self.subjects.insert(subject, claims);
    }

    fn untrack_claim(&mut self, id: ClaimId) {
        let Some(subject) = self.subject_of.remove(&id) else {
            return;
        };
        if let Some(set) = self.subjects.get_mut(&subject) {
            set.remove(&id);
            if set.is_empty() {
                self.subjects.remove(&subject);
                self.empty.insert(subject);
            }
        }
    }

    fn put_claim(&mut self, claim: &Claim) -> bool {
        if self.subject_of.len() >= MAX_CLAIMS {
            return false;
        }
        let set = if let Some(set) = self.subjects.get_mut(&claim.subject) {
            set
        } else if self.empty.remove(&claim.subject) {
            self.subjects.entry(claim.subject).or_default()
        } else {
            return true;
        };
        set.insert(claim.id, eligible(claim));
        self.subject_of.insert(claim.id, claim.subject);
        true
    }

    /// Brings the memory to `head` by what the log says changed; `false` when it cannot say
    /// (the memory is then useless).
    ///
    /// A node that did not exist at the old head and does exist now was created in between; no
    /// claim could name it as its subject before, so it is a subject without claims unless a
    /// claim among the changed nodes says otherwise.
    pub(crate) async fn advance(
        &mut self,
        store: &dyn Store,
        ctx: &TenantCtx,
        head: &CommitId,
    ) -> Result<bool, ConflictError> {
        let Some(changed) = changed_since(store, ctx, head, &self.head).await? else {
            return Ok(false);
        };
        let now = store
            .get_nodes(ctx, &Ref::Commit(head.clone()), &changed)
            .await?;
        let before = store
            .get_nodes(ctx, &Ref::Commit(self.head.clone()), &changed)
            .await?;
        let mut claims: Vec<Claim> = Vec::new();
        for ((id, node), old) in changed.iter().zip(&now).zip(&before) {
            self.untrack_claim(ClaimId::from(*id));
            let Some(node) = node else { continue };
            if old.is_none() && !self.knows(*id) && self.empty.len() < MAX_EMPTY {
                self.empty.insert(*id);
            }
            if node.ty.as_str() == Claim::TYPE {
                let Ok(rec) = Record::<Claim>::from_node(node) else {
                    return Ok(false);
                };
                claims.push(rec.value);
            }
        }
        for claim in &claims {
            if !self.put_claim(claim) {
                return Ok(false);
            }
        }
        self.head = head.clone();
        Ok(true)
    }
}

/// The nodes changed by the commits after `since` up to and including `head`, sorted, or `None`
/// when that cannot be said exactly: `since` is not among the last [`MAX_COMMITS`] first
/// parents, a commit on the way is a merge, or more than [`MAX_NODES`] nodes changed.
async fn changed_since(
    store: &dyn Store,
    ctx: &TenantCtx,
    head: &CommitId,
    since: &CommitId,
) -> Result<Option<Vec<NodeId>>, ConflictError> {
    let log = store
        .log(ctx, &Ref::Commit(head.clone()), MAX_COMMITS + 1)
        .await?;
    let mut changed: BTreeSet<NodeId> = BTreeSet::new();
    for commit in &log {
        if &commit.id == since {
            return Ok((changed.len() <= MAX_NODES).then(|| changed.into_iter().collect()));
        }
        if commit.parents.len() != 1 {
            return Ok(None);
        }
        changed.extend(commit.changed_nodes.iter().copied());
        if changed.len() > MAX_NODES {
            return Ok(None);
        }
    }
    Ok(None)
}
