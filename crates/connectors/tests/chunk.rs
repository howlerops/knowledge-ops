#![allow(clippy::unwrap_used)]
use ko_connectors::chunk;

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Deterministic pseudo-random generator.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

#[test]
fn chunk_properties() {
    let alphabet = [
        "a", "bb", "ccc", " ", " ", "\n", "\n\n", ".", ". ", "!", "é", "日本", "😀", "x",
    ];
    let mut rng = Lcg(7);
    for case in 0..300 {
        let n = (rng.next() % 200) as usize;
        let text: String = (0..n)
            .map(|_| alphabet[(rng.next() as usize) % alphabet.len()])
            .collect();
        let max = 1 + (rng.next() % 40) as usize;
        let chunks = chunk(&text, max);
        for c in &chunks {
            assert!(!c.is_empty(), "case {case}: empty chunk");
            assert!(c.chars().count() <= max, "case {case}: chunk too long");
            assert_eq!(c.trim(), c, "case {case}: untrimmed chunk");
        }
        assert_eq!(
            squash(&chunks.concat()),
            squash(&text),
            "case {case}: lost text (max {max})"
        );
    }
}

#[test]
fn chunk_edge_cases_and_preferences() {
    assert!(chunk("", 10).is_empty());
    assert!(chunk(" \n\t ", 10).is_empty());
    assert_eq!(chunk("short", 10), vec!["short"]);
    // max 0 is treated as 1 and still terminates without empties
    assert_eq!(chunk("ab", 0), vec!["a", "b"]);
    // paragraph break preferred over sentence break
    let text = "First sentence. Second one.\n\nThird paragraph here.";
    assert_eq!(
        chunk(text, 30),
        vec!["First sentence. Second one.", "Third paragraph here."]
    );
    // sentence break preferred over a word break
    assert_eq!(
        chunk("Alpha beta gamma. Delta epsilon zeta", 25),
        vec!["Alpha beta gamma.", "Delta epsilon zeta"]
    );
    // no whitespace: hard cut on character boundaries
    assert_eq!(chunk("日本語日本語", 4), vec!["日本語日", "本語"]);
}
