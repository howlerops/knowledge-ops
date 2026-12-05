#![allow(clippy::unwrap_used)]
mod common;

use std::collections::BTreeSet;

use common::labels;
use ko_interview::*;

fn facts(
    topic: &[&str],
    roles: &[&str],
    campaign: usize,
    invites: u32,
    trust: TopicTrust,
) -> AutonomyFacts {
    AutonomyFacts {
        topic_labels: labels(topic),
        interviewee_roles: roles
            .iter()
            .map(|r| (*r).to_owned())
            .collect::<BTreeSet<_>>(),
        campaign_size: campaign,
        invites_last_7_days: invites,
        trust,
    }
}

#[test]
fn autonomy_decision_table() {
    use ApprovalReason::*;
    use AutonomyDecision::*;
    let policy = AutonomyPolicy::default();
    let none = TopicTrust::default();
    let trusted = TopicTrust {
        approved_unchanged: 10,
        changed_or_rejected: 0,
    };
    assert!(trusted.is_trusted(&policy));
    let cases: Vec<(&str, AutonomyFacts, AutonomyDecision)> = vec![
        ("plain", facts(&[], &["member"], 1, 0, none), Invite),
        ("at campaign limit", facts(&[], &[], 5, 0, none), Invite),
        (
            "over campaign limit",
            facts(&[], &[], 6, 0, none),
            NeedsApproval(vec![LargeCampaign]),
        ),
        (
            "trusted doubles campaign",
            facts(&[], &[], 10, 0, trusted),
            Invite,
        ),
        (
            "trusted still capped",
            facts(&[], &[], 11, 0, trusted),
            NeedsApproval(vec![LargeCampaign]),
        ),
        (
            "senior",
            facts(&[], &["admin"], 1, 0, none),
            NeedsApproval(vec![SeniorInterviewee]),
        ),
        (
            "senior waived by trust",
            facts(&[], &["admin"], 1, 0, trusted),
            Invite,
        ),
        (
            "sensitive",
            facts(&["confidential"], &[], 1, 0, none),
            NeedsApproval(vec![SensitiveTopic]),
        ),
        (
            "other label is not sensitive",
            facts(&["hr"], &[], 1, 0, none),
            Invite,
        ),
        (
            "all reasons in order",
            facts(&["confidential"], &["admin"], 6, 1, none),
            NeedsApproval(vec![SensitiveTopic, SeniorInterviewee, LargeCampaign]),
        ),
        ("below invite limit", facts(&[], &[], 1, 1, none), Invite),
        ("at invite limit", facts(&[], &[], 1, 2, none), RateLimited),
        (
            "rate limit wins",
            facts(&["confidential"], &["admin"], 99, 5, none),
            RateLimited,
        ),
    ];
    for (name, f, want) in cases {
        assert_eq!(decide(&policy, &f), want, "case: {name}");
    }
    let d = AutonomyPolicy::default();
    assert_eq!(d.senior_roles, vec!["admin".to_owned()]);
    assert_eq!(
        (
            d.max_autonomous_campaign,
            d.max_invites_per_person_per_week,
            d.trust_min_samples
        ),
        (5, 2, 5)
    );
    assert!((d.trust_threshold - 0.8).abs() < 1e-12);
}
