#![allow(clippy::unwrap_used)]
mod common;

use std::collections::BTreeSet;

use common::labels;
use ko_interview::*;

#[test]
fn autonomy_sensitive_never_waived() {
    let policy = AutonomyPolicy::default();
    let trusted = TopicTrust {
        approved_unchanged: 1000,
        changed_or_rejected: 0,
    };
    assert!(trusted.is_trusted(&policy));
    let facts = AutonomyFacts {
        topic_labels: labels(&["confidential"]),
        interviewee_roles: BTreeSet::new(),
        campaign_size: 1,
        invites_last_7_days: 0,
        trust: trusted,
    };
    assert_eq!(
        decide(&policy, &facts),
        AutonomyDecision::NeedsApproval(vec![ApprovalReason::SensitiveTopic])
    );
}
