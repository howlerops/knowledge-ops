#![allow(clippy::unwrap_used)]

use ko_kernel::LogOdds;

#[test]
fn log_odds_roundtrip_and_clamp() {
    let mut p = 0.001;
    while p <= 0.999 {
        let back = LogOdds::from_probability(p).probability();
        assert!((back - p).abs() < 1e-9, "p={p} back={back}");
        p += 0.001;
    }
    assert_eq!(LogOdds::from_probability(0.0).value(), -LogOdds::MAX_ABS);
    assert_eq!(LogOdds::from_probability(1.0).value(), LogOdds::MAX_ABS);
    assert_eq!(LogOdds::from_probability(-3.0).value(), -LogOdds::MAX_ABS);
    assert_eq!(LogOdds::from_probability(3.0).value(), LogOdds::MAX_ABS);
    assert_eq!(LogOdds::ZERO.probability(), 0.5);
    assert_eq!(LogOdds::new(f64::NAN).value(), 0.0);
    assert_eq!(LogOdds::new(100.0).value(), 20.0);
    assert_eq!(LogOdds::new(-100.0).value(), -20.0);
    assert_eq!(LogOdds::new(f64::INFINITY).value(), 20.0);
    assert_eq!(LogOdds::ZERO.add(1.5).value(), 1.5);
    assert_eq!(LogOdds::new(19.0).add(5.0).value(), 20.0);
    assert_eq!(LogOdds::new(-19.0).add(-5.0).value(), -20.0);
    assert!(LogOdds::new(1.0) > LogOdds::new(0.5));
    // Deserialisation clamps.
    let v: LogOdds = serde_json::from_str("99.0").unwrap();
    assert_eq!(v.value(), 20.0);
}
