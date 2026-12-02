//! Autonomy policy: may the system invite this person on its own?

use std::collections::BTreeSet;

use ko_kernel::{Label, LabelSet};

#[derive(Debug, Clone, PartialEq)]
pub struct AutonomyPolicy {
    pub sensitive_labels: LabelSet,
    pub senior_roles: Vec<String>,
    pub max_autonomous_campaign: usize,
    pub max_invites_per_person_per_week: u32,
    pub trust_min_samples: u32,
    pub trust_threshold: f64,
}

impl Default for AutonomyPolicy {
    fn default() -> Self {
        Self {
            sensitive_labels: LabelSet::from_labels(Label::new("confidential").ok()),
            senior_roles: vec!["admin".to_owned()],
            max_autonomous_campaign: 5,
            max_invites_per_person_per_week: 2,
            trust_min_samples: 5,
            trust_threshold: 0.8,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TopicTrust {
    pub approved_unchanged: u32,
    pub changed_or_rejected: u32,
}

impl TopicTrust {
    /// Laplace-smoothed approval rate.
    pub fn score(&self) -> f64 {
        let ok = f64::from(self.approved_unchanged);
        let bad = f64::from(self.changed_or_rejected);
        (ok + 1.0) / (ok + bad + 2.0)
    }

    pub fn is_trusted(&self, policy: &AutonomyPolicy) -> bool {
        let samples = self
            .approved_unchanged
            .saturating_add(self.changed_or_rejected);
        samples >= policy.trust_min_samples && self.score() >= policy.trust_threshold
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AutonomyFacts {
    pub topic_labels: LabelSet,
    pub interviewee_roles: BTreeSet<String>,
    pub campaign_size: usize,
    pub invites_last_7_days: u32,
    pub trust: TopicTrust,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalReason {
    SensitiveTopic,
    SeniorInterviewee,
    LargeCampaign,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutonomyDecision {
    Invite,
    NeedsApproval(Vec<ApprovalReason>),
    RateLimited,
}

pub fn decide(policy: &AutonomyPolicy, facts: &AutonomyFacts) -> AutonomyDecision {
    if facts.invites_last_7_days >= policy.max_invites_per_person_per_week {
        return AutonomyDecision::RateLimited;
    }
    let trusted = facts.trust.is_trusted(policy);
    let mut reasons = Vec::new();
    if facts
        .topic_labels
        .iter()
        .any(|l| policy.sensitive_labels.contains(l))
    {
        reasons.push(ApprovalReason::SensitiveTopic);
    }
    let senior = policy
        .senior_roles
        .iter()
        .any(|r| facts.interviewee_roles.contains(r));
    if senior && !trusted {
        reasons.push(ApprovalReason::SeniorInterviewee);
    }
    let limit = if trusted {
        policy.max_autonomous_campaign.saturating_mul(2)
    } else {
        policy.max_autonomous_campaign
    };
    if facts.campaign_size > limit {
        reasons.push(ApprovalReason::LargeCampaign);
    }
    if reasons.is_empty() {
        AutonomyDecision::Invite
    } else {
        AutonomyDecision::NeedsApproval(reasons)
    }
}
