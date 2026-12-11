//! Display numbering of citations: 1..n in the order they first appear in the answer text.

use std::collections::BTreeMap;

use crate::types::Citation;

/// Rewrites the `[n]` markers in `text` and the citations' `index` so that the numbers the
/// reader sees run 1..n in order of first appearance. `citations` carry the numbers the
/// composer used (their position in the candidate list). A marker that names no citation is
/// dropped. Citations the text never mentions follow the mentioned ones, in their given order.
pub(crate) fn renumber(text: &str, citations: Vec<Citation>) -> (String, Vec<Citation>) {
    let known: BTreeMap<usize, usize> = citations
        .iter()
        .enumerate()
        .map(|(pos, c)| (c.index, pos))
        .collect();
    let mut display: BTreeMap<usize, usize> = BTreeMap::new();
    let mut next = 1usize;
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let inner = &after[..close];
        match parse_group(inner) {
            Some(nums) => {
                let mut shown = Vec::new();
                for n in nums {
                    if !known.contains_key(&n) {
                        continue;
                    }
                    let d = *display.entry(n).or_insert_with(|| {
                        let d = next;
                        next += 1;
                        d
                    });
                    if !shown.contains(&d) {
                        shown.push(d);
                    }
                }
                if shown.is_empty() {
                    // A marker for nothing the reader can see: drop it and the space before it.
                    if out.ends_with(' ') {
                        out.pop();
                    }
                } else {
                    let joined: Vec<String> = shown.iter().map(usize::to_string).collect();
                    out.push('[');
                    out.push_str(&joined.join(", "));
                    out.push(']');
                }
            }
            None => {
                out.push('[');
                out.push_str(inner);
                out.push(']');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);

    // Citations never mentioned in the text come last.
    for c in &citations {
        display.entry(c.index).or_insert_with(|| {
            let d = next;
            next += 1;
            d
        });
    }
    let mut renumbered: Vec<Citation> = citations
        .into_iter()
        .map(|mut c| {
            c.index = display.get(&c.index).copied().unwrap_or(c.index);
            c
        })
        .collect();
    renumbered.sort_by_key(|c| c.index);
    (out, renumbered)
}

/// `1`, `1, 4` or `1,4`: digits separated by commas. Anything else is not a marker.
fn parse_group(inner: &str) -> Option<Vec<usize>> {
    let mut nums = Vec::new();
    for part in inner.split(',') {
        let part = part.trim();
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums.push(part.parse().ok()?);
    }
    Some(nums)
}

#[cfg(test)]
mod tests {
    use ko_kernel::{ClaimId, ClaimKind};

    use super::*;

    fn cit(index: usize) -> Citation {
        Citation {
            index,
            claim: ClaimId::new(),
            statement: format!("claim {index}"),
            probability: 0.9,
            kind: ClaimKind::Fact,
            sources: Vec::new(),
        }
    }

    fn indexes(cs: &[Citation]) -> Vec<usize> {
        cs.iter().map(|c| c.index).collect()
    }

    #[test]
    fn gaps_close_and_order_follows_the_text() {
        let cs = vec![cit(1), cit(4)];
        let (text, out) = renumber("Net 30 [1]. Rebate 3% [4].", cs);
        assert_eq!(text, "Net 30 [1]. Rebate 3% [2].");
        assert_eq!(indexes(&out), vec![1, 2]);
        assert_eq!(out[1].statement, "claim 4");
    }

    #[test]
    fn first_appearance_decides_not_the_used_order() {
        let cs = vec![cit(2), cit(7)];
        let (text, out) = renumber("A [7] then B [2].", cs);
        assert_eq!(text, "A [1] then B [2].");
        assert_eq!(indexes(&out), vec![1, 2]);
        assert_eq!(out[0].statement, "claim 7");
    }

    #[test]
    fn repeated_citations_share_one_number() {
        let cs = vec![cit(3), cit(9)];
        let (text, out) = renumber("X [9]. Y [3]. Z [9].", cs);
        assert_eq!(text, "X [1]. Y [2]. Z [1].");
        assert_eq!(indexes(&out), vec![1, 2]);
    }

    #[test]
    fn grouped_markers_are_renumbered_and_unknown_markers_dropped() {
        let cs = vec![cit(5), cit(8)];
        let (text, out) = renumber("Both [8, 5] but not [12] or [x].", cs);
        assert_eq!(text, "Both [1, 2] but not or [x].");
        assert_eq!(indexes(&out), vec![1, 2]);
    }

    #[test]
    fn unmentioned_citations_follow_the_mentioned_ones() {
        let cs = vec![cit(1), cit(6)];
        let (text, out) = renumber("Only the second [6].", cs);
        assert_eq!(text, "Only the second [1].");
        assert_eq!(indexes(&out), vec![1, 2]);
        assert_eq!(out[0].statement, "claim 6");
    }

    #[test]
    fn an_unclosed_bracket_is_left_alone() {
        let (text, _) = renumber("odd [1", vec![cit(1)]);
        assert_eq!(text, "odd [1");
    }

    #[test]
    fn markdown_structure_survives_renumbering() {
        let cs = vec![cit(3), cit(5), cit(9)];
        let text = "Two rivals.\n\n### Acme\n- **Acme**: $900 [5]\n- Slow [9, 3]\n\n\
                    | Rival | Price |\n|---|---|\n| Acme | $900 [5] |\n| Beta | gone [12] |\n";
        let (out, cits) = renumber(text, cs);
        assert_eq!(
            out,
            "Two rivals.\n\n### Acme\n- **Acme**: $900 [1]\n- Slow [2, 3]\n\n\
             | Rival | Price |\n|---|---|\n| Acme | $900 [1] |\n| Beta | gone |\n"
        );
        assert_eq!(indexes(&cits), vec![1, 2, 3]);
        assert_eq!(cits[1].statement, "claim 9");
    }

    #[test]
    fn adjacent_markers_and_links_are_handled() {
        let (out, _) = renumber("A [4][2] and [see](http://x) [2].", vec![cit(2), cit(4)]);
        assert_eq!(out, "A [1][2] and [see](http://x) [2].");
    }
}
