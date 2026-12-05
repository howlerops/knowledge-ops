#![allow(clippy::unwrap_used)]

use ko_interview::*;

fn t(ok: u32, bad: u32) -> TopicTrust {
    TopicTrust {
        approved_unchanged: ok,
        changed_or_rejected: bad,
    }
}

#[test]
fn autonomy_trust_score_and_threshold() {
    let policy = AutonomyPolicy::default();
    assert!((t(0, 0).score() - 0.5).abs() < 1e-12);
    assert!((t(8, 0).score() - 0.9).abs() < 1e-12);
    assert!((t(2, 2).score() - 0.5).abs() < 1e-12);
    // Too few samples even with a perfect record: 4 samples, score 5/6.
    assert!(!t(4, 0).is_trusted(&policy));
    // 5 samples, score 6/7 = 0.857.
    assert!(t(5, 0).is_trusted(&policy));
    // 8 ok + 1 bad: 9/11 = 0.818 trusted; 7 ok + 2 bad: 8/11 = 0.727 not.
    assert!(t(8, 1).is_trusted(&policy));
    assert!(!t(7, 2).is_trusted(&policy));
    // Exactly at the threshold counts: 3 ok -> 4/5 = 0.8 with min samples lowered.
    let low = AutonomyPolicy {
        trust_min_samples: 3,
        ..AutonomyPolicy::default()
    };
    assert!(t(3, 0).is_trusted(&low));
    assert!(!t(2, 1).is_trusted(&low));
}
