#![allow(clippy::unwrap_used)]

use chrono::{DateTime, Duration, TimeZone, Utc};
use ko_belief::{
    Assertion, BeliefConfig, ClaimEvidence, Linked, Reliability, ResolutionOutcome, score,
};
use ko_kernel::{LogOdds, SourceKind};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 2, 12, 0, 0).unwrap()
}

fn assertion(kind: SourceKind, origin: &str, reliability: f64, at: DateTime<Utc>) -> Assertion {
    Assertion {
        source_kind: kind,
        origin: origin.to_string(),
        reliability,
        at,
    }
}

fn turn(origin: &str) -> Assertion {
    assertion(SourceKind::InterviewTurn, origin, 0.5, now())
}

fn evidence(assertions: Vec<Assertion>) -> ClaimEvidence {
    ClaimEvidence {
        assertions,
        supports: vec![],
        contradicts: vec![],
        resolution: None,
        half_life_days: None,
    }
}

fn logit(p: f64) -> f64 {
    (p / (1.0 - p)).ln()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
fn worked_example_single_and_repeated() {
    let cfg = BeliefConfig::default();
    let single = score(&cfg, &evidence(vec![turn("alice")]), now());
    assert!(close(single.belief.value(), logit(0.70)));
    assert!((single.belief.value() - 0.8473).abs() < 1e-4);

    let same = score(&cfg, &evidence(vec![turn("alice"), turn("alice")]), now());
    assert!(close(same.belief.value(), logit(0.70) * 1.25));
    assert!((same.belief.value() - 1.0591).abs() < 1e-4);

    let other = score(&cfg, &evidence(vec![turn("alice"), turn("bob")]), now());
    assert!(close(other.belief.value(), logit(0.70) * 2.0));
    assert!((other.belief.value() - 1.6946).abs() < 1e-4);
}

#[test]
fn reliability_shifts_evidence() {
    let cfg = BeliefConfig::default();
    let at = now();
    let neutral = score(
        &cfg,
        &evidence(vec![assertion(SourceKind::Message, "a", 0.5, at)]),
        at,
    );
    assert!(close(neutral.from_assertions, logit(0.55)));

    let trusted = score(
        &cfg,
        &evidence(vec![assertion(SourceKind::Message, "a", 0.9, at)]),
        at,
    );
    assert!(close(trusted.from_assertions, logit(0.55) + logit(0.9)));
    assert!(trusted.belief > neutral.belief);

    let distrusted = score(
        &cfg,
        &evidence(vec![assertion(SourceKind::Message, "a", 0.1, at)]),
        at,
    );
    assert!(close(distrusted.from_assertions, logit(0.55) + logit(0.1)));
    assert!(distrusted.belief < neutral.belief);

    // Reliability is clamped to [0.05, 0.95].
    let extreme = score(
        &cfg,
        &evidence(vec![assertion(SourceKind::Message, "a", 1.0, at)]),
        at,
    );
    assert!(close(extreme.from_assertions, logit(0.55) + logit(0.95)));
}

#[test]
fn half_life_decay() {
    let cfg = BeliefConfig::default();
    let at = now();
    let fresh = score(
        &cfg,
        &evidence(vec![assertion(SourceKind::Issue, "a", 0.5, at)]),
        at,
    );
    let one_half_life_ago = at - Duration::days(365);
    let aged = score(
        &cfg,
        &evidence(vec![assertion(
            SourceKind::Issue,
            "a",
            0.5,
            one_half_life_ago,
        )]),
        at,
    );
    assert!(close(aged.from_assertions, fresh.from_assertions * 0.5));

    // Custom half-life on the claim overrides the config default.
    let mut ev = evidence(vec![assertion(
        SourceKind::Issue,
        "a",
        0.5,
        one_half_life_ago,
    )]);
    ev.half_life_days = Some(30.0);
    let custom = score(&cfg, &ev, at);
    assert!(close(
        custom.from_assertions,
        logit(0.80) * 0.5_f64.powf(365.0 / 30.0)
    ));

    // Future assertions are not decayed above 1.
    let future = score(
        &cfg,
        &evidence(vec![assertion(
            SourceKind::Issue,
            "a",
            0.5,
            at + Duration::days(10),
        )]),
        at,
    );
    assert!(close(future.from_assertions, fresh.from_assertions));
}

#[test]
fn same_origin_discount_geometric() {
    let cfg = BeliefConfig::default();
    let at = now();
    let one = logit(0.70);
    let ev = evidence(vec![turn("a"), turn("a"), turn("a")]);
    let s = score(&cfg, &ev, at);
    assert!(close(s.from_assertions, one * (1.0 + 0.25 + 0.0625)));

    // Four from the same origin, plus one independent.
    let ev = evidence(vec![turn("a"), turn("a"), turn("a"), turn("a"), turn("b")]);
    let s = score(&cfg, &ev, at);
    assert!(close(
        s.from_assertions,
        one * (1.0 + 0.25 + 0.0625 + 0.015625 + 1.0)
    ));
}

#[test]
fn supports_and_contradictions() {
    let cfg = BeliefConfig::default();
    let at = now();
    let base = evidence(vec![turn("a")]);

    // Support at probability 0.8 from an independent origin: weight * (2*0.8 - 1) = 0.6.
    let mut ev = base.clone();
    ev.supports.push(Linked {
        belief: LogOdds::from_probability(0.8),
        origin: "x".into(),
    });
    let s = score(&cfg, &ev, at);
    assert!(close(s.from_supports, 0.6));

    // Same origin as an assertion: discounted by 0.25.
    let mut ev = base.clone();
    ev.supports.push(Linked {
        belief: LogOdds::from_probability(0.8),
        origin: "a".into(),
    });
    let s = score(&cfg, &ev, at);
    assert!(close(s.from_supports, 0.6 * 0.25));

    // Contradiction at 0.9 from an independent origin: -1.5 * 0.8.
    let mut ev = base.clone();
    ev.contradicts.push(Linked {
        belief: LogOdds::from_probability(0.9),
        origin: "x".into(),
    });
    let s = score(&cfg, &ev, at);
    assert!(close(s.from_contradictions, -1.5 * 0.8));

    // Same-origin contradiction is discounted too.
    let mut ev = base.clone();
    ev.contradicts.push(Linked {
        belief: LogOdds::from_probability(0.9),
        origin: "a".into(),
    });
    let s = score(&cfg, &ev, at);
    assert!(close(s.from_contradictions, -1.5 * 0.8 * 0.25));

    // Links at probability <= 0.5 contribute nothing.
    let mut ev = base.clone();
    ev.supports.push(Linked {
        belief: LogOdds::from_probability(0.5),
        origin: "x".into(),
    });
    ev.supports.push(Linked {
        belief: LogOdds::from_probability(0.2),
        origin: "y".into(),
    });
    ev.contradicts.push(Linked {
        belief: LogOdds::from_probability(0.3),
        origin: "z".into(),
    });
    let s = score(&cfg, &ev, at);
    assert_eq!(s.from_supports, 0.0);
    assert_eq!(s.from_contradictions, 0.0);
    assert!(close(s.belief.value(), logit(0.70)));
}

#[test]
fn resolution_dominates() {
    let cfg = BeliefConfig::default();
    let at = now();
    // A weak claim that is then won: the +6 resolution sets the sign.
    let mut won = evidence(vec![assertion(
        SourceKind::Other("x".into()),
        "a",
        0.05,
        at,
    )]);
    won.resolution = Some(ResolutionOutcome::Won);
    let s = score(&cfg, &won, at);
    assert!(close(s.from_resolution, 6.0));
    assert!(close(s.belief.value(), 6.0 + logit(0.55) + logit(0.05)));
    assert!(s.belief > LogOdds::ZERO);

    // Strong-ish support that is then lost: the -6 resolution flips the sign.
    let mut lost = evidence(vec![assertion(SourceKind::Issue, "a", 0.95, at)]);
    lost.resolution = Some(ResolutionOutcome::Lost);
    let s = score(&cfg, &lost, at);
    assert!(close(s.from_resolution, -6.0));
    assert!(close(s.belief.value(), logit(0.80) + logit(0.95) - 6.0));
    assert!(s.belief < LogOdds::ZERO);

    // Resolution is not decayed: even very old evidence leaves the full weight.
    let mut old = evidence(vec![]);
    old.resolution = Some(ResolutionOutcome::Won);
    let s = score(&cfg, &old, at + Duration::days(10_000));
    assert!(close(s.from_resolution, 6.0));
}

#[test]
fn no_evidence_is_zero() {
    let cfg = BeliefConfig::default();
    let s = score(&cfg, &evidence(vec![]), now());
    assert_eq!(s.belief, LogOdds::ZERO);
    assert_eq!(s.from_assertions, 0.0);
    assert_eq!(s.from_supports, 0.0);
    assert_eq!(s.from_contradictions, 0.0);
    assert_eq!(s.from_resolution, 0.0);
}

#[test]
fn order_independent() {
    let cfg = BeliefConfig::default();
    let at = now();
    let assertions = vec![
        assertion(SourceKind::InterviewTurn, "a", 0.8, at - Duration::days(3)),
        assertion(SourceKind::Message, "a", 0.3, at - Duration::days(40)),
        assertion(SourceKind::Issue, "b", 0.6, at - Duration::days(1)),
        assertion(SourceKind::Upload, "c", 0.5, at),
        assertion(
            SourceKind::Other("x".into()),
            "a",
            0.7,
            at - Duration::days(3),
        ),
        assertion(SourceKind::Message, "b", 0.4, at - Duration::days(200)),
        // Exact duplicate: ties must not depend on position.
        assertion(SourceKind::Upload, "c", 0.5, at),
    ];
    let supports = vec![
        Linked {
            belief: LogOdds::from_probability(0.9),
            origin: "a".into(),
        },
        Linked {
            belief: LogOdds::from_probability(0.7),
            origin: "z".into(),
        },
        Linked {
            belief: LogOdds::from_probability(0.7),
            origin: "q".into(),
        },
    ];
    let contradicts = vec![
        Linked {
            belief: LogOdds::from_probability(0.6),
            origin: "b".into(),
        },
        Linked {
            belief: LogOdds::from_probability(0.95),
            origin: "w".into(),
        },
    ];

    let make = |a: Vec<Assertion>, s: Vec<Linked>, c: Vec<Linked>| ClaimEvidence {
        assertions: a,
        supports: s,
        contradicts: c,
        resolution: Some(ResolutionOutcome::Lost),
        half_life_days: Some(90.0),
    };
    let reference = score(
        &cfg,
        &make(assertions.clone(), supports.clone(), contradicts.clone()),
        at,
    );

    let mut rev_a = assertions.clone();
    rev_a.reverse();
    let mut rev_s = supports.clone();
    rev_s.reverse();
    let mut rev_c = contradicts.clone();
    rev_c.reverse();
    assert_eq!(reference, score(&cfg, &make(rev_a, rev_s, rev_c), at));

    // Several deterministic rotations and a fixed-seed shuffle.
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    for round in 0..16 {
        let mut a = assertions.clone();
        let mut s = supports.clone();
        let mut c = contradicts.clone();
        for i in (1..a.len()).rev() {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            a.swap(i, (seed >> 33) as usize % (i + 1));
        }
        let (la, ls, lc) = (a.len(), s.len(), c.len());
        a.rotate_left(round % la);
        s.rotate_left(round % ls);
        c.rotate_left(round % lc);
        assert_eq!(reference, score(&cfg, &make(a, s, c), at), "round {round}");
    }
}

#[test]
fn hostile_inputs_never_nan() {
    let at = now();
    let bad = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -1.0,
        0.0,
        1.0,
        1e300,
    ];
    let mut configs = vec![BeliefConfig::default()];
    for &v in &bad {
        let c = BeliefConfig {
            prior_message: v,
            same_origin_discount: v,
            support_weight: v,
            contradict_weight: v,
            resolution_weight: v,
            default_half_life_days: v,
            ..BeliefConfig::default()
        };
        configs.push(c);
    }

    let mut checked = 0;
    for cfg in &configs {
        for &rel in &bad {
            for &half in &[
                None,
                Some(f64::NAN),
                Some(-3.0),
                Some(0.0),
                Some(f64::INFINITY),
                Some(1e-300),
            ] {
                for &age in &[0i64, -400, 400 * 365, 10_000_000] {
                    let mut ev = evidence(vec![
                        assertion(SourceKind::Message, "a", rel, at - Duration::days(age)),
                        assertion(SourceKind::Other("n".into()), "a", rel, at),
                    ]);
                    ev.half_life_days = half;
                    ev.supports.push(Linked {
                        belief: LogOdds::new(f64::NAN),
                        origin: "a".into(),
                    });
                    ev.contradicts.push(Linked {
                        belief: LogOdds::new(f64::INFINITY),
                        origin: "b".into(),
                    });
                    ev.resolution = Some(ResolutionOutcome::Won);
                    let s = score(cfg, &ev, at);
                    for part in [
                        s.belief.value(),
                        s.from_assertions,
                        s.from_supports,
                        s.from_contradictions,
                        s.from_resolution,
                    ] {
                        assert!(part.is_finite(), "non-finite part {part} for {cfg:?}");
                    }
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 0);
}

#[test]
fn reliability_beta_updates() {
    let r = Reliability::UNKNOWN;
    assert_eq!(r.mean(), 0.5);
    let r = r.observe(ko_belief::ResolutionOutcome::Won);
    assert_eq!(
        r,
        Reliability {
            alpha: 2.0,
            beta: 1.0
        }
    );
    assert!((r.mean() - 2.0 / 3.0).abs() < 1e-12);
    let r = r
        .observe(ResolutionOutcome::Lost)
        .observe(ResolutionOutcome::Lost);
    assert_eq!(
        r,
        Reliability {
            alpha: 2.0,
            beta: 3.0
        }
    );
    assert!((r.mean() - 0.4).abs() < 1e-12);
    assert_eq!(Reliability::default(), Reliability::UNKNOWN);
    // Hostile stored parameters never give NaN.
    let bad = Reliability {
        alpha: f64::NAN,
        beta: -2.0,
    };
    assert!(bad.mean().is_finite());
    assert!(bad.observe(ResolutionOutcome::Won).mean().is_finite());
}

#[test]
fn score_breakdown_sums_to_belief() {
    let cfg = BeliefConfig::default();
    let at = now();
    let mut ev = evidence(vec![
        assertion(SourceKind::Issue, "a", 0.7, at - Duration::days(10)),
        assertion(SourceKind::Issue, "a", 0.6, at - Duration::days(2)),
        assertion(SourceKind::Message, "b", 0.4, at - Duration::days(100)),
    ]);
    ev.supports.push(Linked {
        belief: LogOdds::from_probability(0.9),
        origin: "c".into(),
    });
    ev.contradicts.push(Linked {
        belief: LogOdds::from_probability(0.7),
        origin: "d".into(),
    });
    ev.resolution = Some(ResolutionOutcome::Won);
    let s = score(&cfg, &ev, at);
    let parts = s.from_assertions + s.from_supports + s.from_contradictions + s.from_resolution;
    assert!(s.from_contradictions <= 0.0);
    assert!((s.belief.value() - parts).abs() < 1e-12);
}
