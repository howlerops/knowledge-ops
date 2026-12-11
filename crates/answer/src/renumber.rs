//! Display numbering of citations: 1..n in the order they first appear in the answer text.

use std::collections::BTreeMap;

use crate::blocks::{Raw, load, render_block, split_fences};
use crate::types::Citation;

/// Rewrites the `[n]` markers in `text` and the citations' `index` so that the numbers the
/// reader sees run 1..n in order of first appearance. `citations` carry the numbers the
/// composer used (their position in the candidate list). A marker that names no citation is
/// dropped. Citations the text never mentions follow the mentioned ones, in their given order.
pub(crate) fn renumber(text: &str, citations: Vec<Citation>) -> (String, Vec<Citation>) {
    let mut n = Numberer {
        known: citations
            .iter()
            .enumerate()
            .map(|(pos, c)| (c.index, pos))
            .collect(),
        display: BTreeMap::new(),
        next: 1,
    };
    let mut out = String::with_capacity(text.len());
    for piece in split_fences(text) {
        match piece {
            Raw::Markdown(s) => out.push_str(&n.text(&s)),
            // A block is one unit: its `cite` lists are renumbered with the text around it and
            // its text is left alone. A fence that is not a valid block (the server removes
            // those first) is treated as text.
            Raw::Fence {
                kind,
                body,
                closed,
                raw,
            } => match load(&kind, &body, closed) {
                Ok(mut block) => {
                    block.for_each_cite(&mut |c| *c = n.cites(c));
                    out.push_str(&render_block(&block));
                    if raw.ends_with('\n') {
                        out.push('\n');
                    }
                }
                Err(_) => out.push_str(&n.text(&raw)),
            },
        }
    }

    // Citations never mentioned in the text come last.
    for c in &citations {
        n.display.entry(c.index).or_insert_with(|| {
            let d = n.next;
            n.next += 1;
            d
        });
    }
    let mut renumbered: Vec<Citation> = citations
        .into_iter()
        .map(|mut c| {
            c.index = n.display.get(&c.index).copied().unwrap_or(c.index);
            c
        })
        .collect();
    renumbered.sort_by_key(|c| c.index);
    (out, renumbered)
}

/// The display numbers handed out so far.
struct Numberer {
    /// Composer number to position in the citation list.
    known: BTreeMap<usize, usize>,
    display: BTreeMap<usize, usize>,
    next: usize,
}

impl Numberer {
    fn show(&mut self, n: usize) -> Option<usize> {
        if !self.known.contains_key(&n) {
            return None;
        }
        let next = &mut self.next;
        Some(*self.display.entry(n).or_insert_with(|| {
            let d = *next;
            *next += 1;
            d
        }))
    }

    /// A `cite` list: known numbers only, shown, once each, ascending.
    fn cites(&mut self, cite: &[usize]) -> Vec<usize> {
        let mut shown: Vec<usize> = cite.iter().filter_map(|n| self.show(*n)).collect();
        shown.sort_unstable();
        shown.dedup();
        shown
    }

    /// Markdown: the `[n]` markers.
    fn text(&mut self, text: &str) -> String {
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
                        if let Some(d) = self.show(n)
                            && !shown.contains(&d)
                        {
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
        out
    }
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

    #[test]
    fn a_blocks_cite_numbers_follow_the_text_and_its_id_stays() {
        let block = "```ko:figures\n{\"v\":1,\"type\":\"figures\",\"id\":\"b7\",\"items\":[\
            {\"label\":\"A\",\"value\":\"1\",\"cite\":[9,4]},{\"label\":\"B\",\"value\":\"2\",\"cite\":[4,2,12]}]}\n```\n";
        let text = format!("Lead [4].\n\n{block}\nAfter [2].\n");
        let (out, cits) = renumber(&text, vec![cit(2), cit(4), cit(9)]);
        // 4 -> 1 (text), 9 -> 2 (block, first time), 2 -> 3 (block, first time); 12 is unknown.
        assert!(out.starts_with("Lead [1].\n\n```ko:figures\n"), "{out}");
        assert!(out.contains("\"id\":\"b7\""), "{out}");
        assert!(out.contains("\"cite\":[1,2]"), "{out}");
        assert!(out.contains("\"cite\":[1,3]"), "{out}");
        assert!(out.ends_with("```\n\nAfter [3].\n"), "{out}");
        assert_eq!(indexes(&cits), vec![1, 2, 3]);
        assert_eq!(cits[1].statement, "claim 9");
    }
}
