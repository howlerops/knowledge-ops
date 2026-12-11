//! The voice of a composed answer (spec 0204): the written rules the composer follows, and a
//! deterministic check of an answer against them.
//!
//! The check is not run when answering. Tests and the eval (`docs/evals/0204-answer-voice.md`)
//! use it to measure what a model actually wrote.

use crate::blocks::{Segment, parse_blocks};

/// The voice rules, appended to the composer's system prompt. The output is Markdown.
pub const VOICE: &str = " Voice: `answer` is Markdown, read on a phone, so keep it short and broken up. Put the \
answer to the question first, in one or two sentences. Then give only what supports it, and \
leave out whatever the question did not ask for. Aim for under 120 words. Go longer only \
when the question asks for a list, a comparison or everything about something, and even \
then keep to the points that matter most (at most four bullets for a subject, price and the \
other figures first, one line each) and about 150 words at the most. One fact is one \
sentence, with no list. Two or more subjects, options or steps are a short bulleted list \
(`- ` lines), one point each; when each subject needs several points, use a `### ` heading \
for each subject with its bullets under it. Compare things on the same attributes in a \
small Markdown table, one row per thing. Never write a paragraph of more than three \
sentences. Bold only the name that starts a bullet, as in `- **Northbeam**: about $2,100 a \
month [1]`; never bold a figure, a label or a word inside a sentence (not `**$2,100**`, not \
`**Disagreement:**`), and never bold the answer sentence. Start with the answer itself: no \
preamble (not \"Based on the information\", \"According to the records\", \"Here is\", \
\"Sure\"), no closing summary, no offer of more help, and no list of what is not recorded \
unless the question asked for it. Use plain words, the company's own terms, numbers with \
units, and dates as written in the statement. A view or an unmeasured claim is marked as \
such in a few words (\"seen by sales, not measured\"). Cite as before: `[n]` after the \
sentence, bullet or table row it supports, never more than two numbers in a row (not `[1] \
[2] [3]`: when a sentence rests on three or more statements, cite the two that matter most, \
or split it), and no statement without one when a numbered statement supports it. When what \
was asked is not recorded, say so in one short line. A disagreement is shown to the person \
by the app next to your answer: mention it in one short line (the two figures), do not \
retell it.";

/// Added after [`VOICE`] when the surface can draw blocks (`AnswerConfig::blocks`, spec 0206).
/// With blocks off the prompt does not mention them.
pub const BLOCKS_VOICE: &str = r#" Blocks: the app can draw a table, a chart, headline figures or steps from a fenced block.
Use one only when it clearly fits, otherwise write plain Markdown. Use `ko:table` for a comparison of two or more
things on the same attributes with three or more rows or columns; `ko:chart` for a series over time, a ranking of
four or more numbers, or shares of a whole (percentages of a total are a pie chart, even with three slices, never a table or a list); `ko:figures` when one to four headline numbers are asked for as such;
`ko:steps` for a procedure of three or more steps. A small comparison stays a Markdown table, and everything else
is plain text. At most two blocks in an answer. One sentence of answer always comes first, then the block; a block
replaces the list or table it would repeat, so never write both. A block is a fence on its own lines: the opening
line is ```ko:table (or ko:chart, ko:figures, ko:steps), the next line is one JSON object, the last line is ```.
Copy every figure in a block unchanged from the numbered statements it cites: never add, average, round or
convert; when a figure is not stated, use null or leave the row out. Each row, series, figure and step has `cite`,
the numbers of the statements it rests on (a list of numbers, not [n] marks), and never put [n] marks inside block
text. Text in a block is short plain text: no HTML, no links, no Markdown. Leave `id` out. Formats, with example
numbers:
table (kind is text, number, money, percent or date; at most 8 columns, 50 rows):
```ko:table
{"v":1,"type":"table","title":"Monthly price","columns":[{"key":"name","label":"Rival","kind":"text"},{"key":"price","label":"Price","kind":"money","unit":"USD"}],"rows":[{"cells":{"name":"Acme","price":900},"cite":[1]},{"cells":{"name":"Beta","price":700},"cite":[2]}]}
```
chart (kind is bar, line, area or pie; line for time, bar for a ranking, pie for shares with one series; at most 6
series and 60 x values; one value per x value, null for a gap):
```ko:chart
{"v":1,"type":"chart","kind":"line","title":"Revenue","x":{"label":"Quarter","values":["Q1","Q2","Q3"]},"series":[{"name":"Revenue","unit":"USD","values":[1.2,3.4,2.8],"cite":[1,2]}]}
```
figures (1 to 4 items; `value` is text, `unit` and `change` are optional):
```ko:figures
{"v":1,"type":"figures","items":[{"label":"Payment terms","value":"Net 30","cite":[3]},{"label":"Rebate","value":"3","unit":"%","change":"up from 2%","cite":[4]}]}
```
steps (2 to 12 items, `detail` optional):
```ko:steps
{"v":1,"type":"steps","items":[{"title":"Send the form","detail":"Within 30 days","cite":[2]},{"title":"Wait for approval","cite":[2]},{"title":"Start the trial","cite":[5]}]}
```"#;

/// Openings that waste the first line of an answer, lowercase.
const BANNED_OPENINGS: &[&str] = &[
    "based on",
    "according to",
    "from the information",
    "from the records",
    "from the statements",
    "the information provided",
    "the records show",
    "the records indicate",
    "here is",
    "here's",
    "here are",
    "sure",
    "certainly",
    "of course",
    "great question",
    "i found",
    "i can tell you",
    "let me",
    "to answer your question",
];

/// Closings that add nothing, lowercase; matched at the start of the last paragraph.
const BANNED_CLOSINGS: &[&str] = &[
    "in summary",
    "in conclusion",
    "overall",
    "to summarize",
    "let me know",
    "feel free",
    "i hope",
    "i can also",
    "would you like",
    "if you'd like",
    "if you would like",
];

/// What [`check_voice`] measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceReport {
    /// Words of text; citation marks and Markdown syntax are not words.
    pub words: usize,
    /// Words in the longest paragraph. A bullet, a heading and a table row are not part of a
    /// paragraph: each bullet counts as its own, headings and tables are skipped.
    pub longest_paragraph: usize,
    /// The banned opening the answer starts with, if any.
    pub banned_preamble: Option<String>,
    /// The banned closing the last paragraph starts with, if any.
    pub banned_closing: Option<String>,
    /// Most citation numbers in one sentence, bullet or table row.
    pub max_marks_per_sentence: usize,
    /// Most citation numbers in one run (`[1][2]`, `[1, 2]`, `[1] [2]`).
    pub max_marks_in_a_row: usize,
    /// Bold text that does not start a bullet (or table row).
    pub stray_bold: usize,
    /// Number of `- ` / `* ` / `1. ` list items, `#` headings and tables.
    pub bullets: usize,
    pub headings: usize,
    pub tables: usize,
    /// Why the Markdown is not well formed (an invalid `ko:` block counts). Empty when it is.
    pub malformed: Vec<String>,
    /// `ko:` blocks (spec 0206) in the text, valid or not. A block is one unit: its JSON does
    /// not count toward `words` or the paragraph measures, and its marks are not read.
    pub blocks: usize,
    /// `true` when the first thing in the text is a block, with no sentence before it.
    pub block_first: bool,
}

impl VoiceReport {
    pub fn well_formed(&self) -> bool {
        self.malformed.is_empty()
    }

    /// `true` when it has a list, a heading or a table.
    pub fn has_structure(&self) -> bool {
        self.bullets + self.headings + self.tables > 0
    }
}

/// Measures `text`, a composed answer, against the voice.
pub fn check_voice(text: &str) -> VoiceReport {
    let mut malformed = Vec::new();
    // A block is one unit: it is checked as a block and leaves the prose measures alone.
    let mut prose = String::new();
    let mut blocks = 0;
    let mut block_first = false;
    for segment in parse_blocks(text) {
        match segment {
            Segment::Markdown(m) => prose.push_str(&m),
            Segment::Block(_) => {
                block_first |= blocks == 0 && count_words(&prose) == 0;
                blocks += 1;
            }
            Segment::Rejected { error, .. } => {
                block_first |= blocks == 0 && count_words(&prose) == 0;
                blocks += 1;
                malformed.push(format!("a block is not valid: {error}"));
            }
        }
    }
    let text = prose.as_str();
    let lines: Vec<&str> = text.lines().collect();
    let mut bullets = 0;
    let mut headings = 0;
    let mut tables = 0;
    let mut stray_bold = 0;
    let mut max_marks_per_sentence = 0;
    let mut max_marks_in_a_row = 0;
    let mut longest = 0;
    // Paragraph being collected: plain lines up to a blank line or a block of another kind.
    let mut para = String::new();
    let mut last_para = String::new();
    let mut in_fence = false;

    let flush = |para: &mut String, longest: &mut usize, last: &mut String| {
        if !para.trim().is_empty() {
            *longest = (*longest).max(count_words(para));
            *last = std::mem::take(para);
        } else {
            para.clear();
        }
    };

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim();
        if t.starts_with("```") {
            in_fence = !in_fence;
            i += 1;
            continue;
        }
        if in_fence {
            i += 1;
            continue;
        }
        if t.is_empty() {
            flush(&mut para, &mut longest, &mut last_para);
            i += 1;
            continue;
        }
        if let Some(h) = heading(t) {
            flush(&mut para, &mut longest, &mut last_para);
            headings += 1;
            match h {
                Ok(()) => {}
                Err(why) => malformed.push(format!("line {}: {why}", i + 1)),
            }
            stray_bold += bold_spans(t).len();
            note_marks(t, &mut max_marks_per_sentence, &mut max_marks_in_a_row);
            i += 1;
            continue;
        }
        if t.starts_with('|') {
            flush(&mut para, &mut longest, &mut last_para);
            let start = i;
            let mut block = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('|') {
                block.push(lines[i].trim());
                i += 1;
            }
            tables += 1;
            check_table(&block, start + 1, &mut malformed);
            for row in &block {
                // The first cell of a row may be bold (the name that starts it).
                let cells = split_row(row);
                for (n, cell) in cells.iter().enumerate() {
                    if n > 0 {
                        stray_bold += bold_spans(cell).len();
                    } else {
                        stray_bold += bold_spans(cell).iter().filter(|(s, _)| *s != 0).count();
                    }
                }
                note_marks(row, &mut max_marks_per_sentence, &mut max_marks_in_a_row);
            }
            continue;
        }
        if let Some(body) = bullet_body(t) {
            flush(&mut para, &mut longest, &mut last_para);
            bullets += 1;
            if body.trim().is_empty() {
                malformed.push(format!("line {}: empty list item", i + 1));
            }
            // A bullet may start with a bold name.
            stray_bold += bold_spans(body).iter().filter(|(s, _)| *s != 0).count();
            longest = longest.max(count_words(body));
            last_para = body.to_owned();
            note_marks(body, &mut max_marks_per_sentence, &mut max_marks_in_a_row);
            check_emphasis(body, i + 1, &mut malformed);
            i += 1;
            continue;
        }
        // A plain line. Lines of one paragraph are joined.
        stray_bold += bold_spans(t).len();
        check_emphasis(t, i + 1, &mut malformed);
        note_marks(t, &mut max_marks_per_sentence, &mut max_marks_in_a_row);
        if !para.is_empty() {
            para.push(' ');
        }
        para.push_str(t);
        i += 1;
    }
    if in_fence {
        malformed.push("a code fence is never closed".to_owned());
    }
    flush(&mut para, &mut longest, &mut last_para);

    let lower = text.trim_start().to_lowercase();
    let banned_preamble = BANNED_OPENINGS
        .iter()
        .find(|b| starts_with_phrase(&lower, b))
        .map(|b| (*b).to_owned());
    let last_lower = last_para.trim_start().to_lowercase();
    let banned_closing = BANNED_CLOSINGS
        .iter()
        .find(|b| starts_with_phrase(&last_lower, b))
        .map(|b| (*b).to_owned());

    VoiceReport {
        words: count_words(text),
        longest_paragraph: longest,
        banned_preamble,
        banned_closing,
        max_marks_per_sentence,
        max_marks_in_a_row,
        stray_bold,
        bullets,
        headings,
        tables,
        malformed,
        blocks,
        block_first,
    }
}

/// `phrase` at the start of `text`, ending at a word boundary.
fn starts_with_phrase(text: &str, phrase: &str) -> bool {
    text.strip_prefix(phrase)
        .is_some_and(|rest| !rest.chars().next().is_some_and(char::is_alphanumeric))
}

/// A heading line: `Some(Ok)` well formed, `Some(Err)` a `#` run that is not one.
fn heading(t: &str) -> Option<Result<(), String>> {
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if hashes == 0 {
        return None;
    }
    if hashes > 6 {
        return None;
    }
    let rest = &t[hashes..];
    if rest.is_empty() {
        return Some(Err("heading with no text".to_owned()));
    }
    if !rest.starts_with(' ') {
        // "#hashtag" is not a heading in CommonMark; a model writing `###Name` meant one.
        return Some(Err("heading marker not followed by a space".to_owned()));
    }
    if rest.trim().is_empty() {
        return Some(Err("heading with no text".to_owned()));
    }
    if hashes > 3 {
        return Some(Err("heading deeper than ###".to_owned()));
    }
    Some(Ok(()))
}

/// The text after a list marker (`- `, `* `, `+ `, `1. `, `1) `).
fn bullet_body(t: &str) -> Option<&str> {
    for m in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(m) {
            return Some(rest);
        }
    }
    if t == "-" || t == "*" {
        return Some("");
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && digits <= 3 {
        let rest = &t[digits..];
        for m in [". ", ") "] {
            if let Some(body) = rest.strip_prefix(m) {
                return Some(body);
            }
        }
    }
    None
}

fn split_row(row: &str) -> Vec<String> {
    let inner = row.trim().trim_start_matches('|');
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    inner.split('|').map(|c| c.trim().to_owned()).collect()
}

fn is_delimiter_row(row: &str) -> bool {
    let cells = split_row(row);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let c = c.trim_matches(':');
            !c.is_empty() && c.chars().all(|ch| ch == '-')
        })
}

fn check_table(block: &[&str], first_line: usize, malformed: &mut Vec<String>) {
    if block.len() < 2 {
        malformed.push(format!(
            "line {first_line}: a table needs a header and a delimiter row"
        ));
        return;
    }
    if !is_delimiter_row(block[1]) {
        malformed.push(format!(
            "line {}: the second row of a table must be a `---` delimiter row",
            first_line + 1
        ));
    }
    let width = split_row(block[0]).len();
    for (n, row) in block.iter().enumerate() {
        if !row.ends_with('|') {
            malformed.push(format!(
                "line {}: table row does not end with `|`",
                first_line + n
            ));
        }
        if split_row(row).len() != width {
            malformed.push(format!(
                "line {}: table row has {} cells, the header has {width}",
                first_line + n,
                split_row(row).len()
            ));
        }
    }
    if block.len() < 3 {
        malformed.push(format!("line {first_line}: a table with no rows"));
    }
}

/// `**` pairs on one line.
fn check_emphasis(line: &str, n: usize, malformed: &mut Vec<String>) {
    if line.matches("**").count() % 2 == 1 {
        malformed.push(format!("line {n}: unclosed `**`"));
    }
}

/// Byte start and text of each `**bold**` span.
fn bold_spans(line: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut rest = line;
    let mut base = 0;
    while let Some(open) = rest.find("**") {
        let after = &rest[open + 2..];
        let Some(close) = after.find("**") else { break };
        out.push((base + open, after[..close].to_owned()));
        let used = open + 2 + close + 2;
        base += used;
        rest = &rest[used..];
    }
    out
}

/// `[1]`, `[1, 2]` and `[A1]` are citation marks.
fn citation_numbers(group: &str) -> Option<usize> {
    let inner = group.strip_prefix('[')?.strip_suffix(']')?;
    let mut count = 0;
    for part in inner.split(',') {
        let p = part.trim();
        let p = p.strip_prefix('A').unwrap_or(p);
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        count += 1;
    }
    Some(count)
}

/// Citation marks of a text as `(byte start, byte end, numbers)`.
fn marks(text: &str) -> Vec<(usize, usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find('[') {
        let start = from + open;
        let Some(close) = text[start..].find(']') else {
            break;
        };
        let end = start + close + 1;
        if let Some(n) = citation_numbers(&text[start..end]) {
            out.push((start, end, n));
        }
        from = start + 1;
    }
    out
}

/// Updates the per-sentence and in-a-row maxima with one line (a sentence ends at `. `, `! ` or
/// `? ` when a mark is not about to follow; a line is always a boundary).
fn note_marks(line: &str, per_sentence: &mut usize, in_a_row: &mut usize) {
    let found = marks(line);
    // Runs: marks separated by nothing or one space.
    let mut run = 0;
    let mut prev_end: Option<usize> = None;
    for (s, e, n) in &found {
        let adjacent = prev_end.is_some_and(|p| line[p..*s].chars().all(|c| c == ' '));
        run = if adjacent { run + n } else { *n };
        *in_a_row = (*in_a_row).max(run);
        prev_end = Some(*e);
    }
    // Sentences: split on terminal punctuation followed by a space, a mark staying with the
    // sentence it follows (`... 30 days [1]. Next` puts the mark before the full stop).
    let mut sentence = 0;
    let bytes = line.as_bytes();
    let mut start = 0;
    for idx in 0..bytes.len() {
        let c = bytes[idx];
        if matches!(c, b'.' | b'!' | b'?')
            && bytes.get(idx + 1).is_none_or(|n| *n == b' ')
            && !is_decimal_or_abbrev(line, idx)
        {
            sentence = sentence.max(count_in(&found, start, idx + 1));
            start = idx + 1;
        }
    }
    sentence = sentence.max(count_in(&found, start, line.len()));
    *per_sentence = (*per_sentence).max(sentence);
}

fn count_in(found: &[(usize, usize, usize)], from: usize, to: usize) -> usize {
    found
        .iter()
        .filter(|(s, _, _)| *s >= from && *s < to)
        .map(|(_, _, n)| n)
        .sum()
}

/// A full stop that does not end a sentence: after a single capital letter (`U.S.`) or a digit
/// (`3.`, as in a numbered line) is left to the space rule; here only the single-letter case.
fn is_decimal_or_abbrev(line: &str, idx: usize) -> bool {
    let before = &line[..idx];
    let word: String = before
        .chars()
        .rev()
        .take_while(|c| !c.is_whitespace())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    matches!(word.as_str(), "e.g" | "i.e" | "vs" | "etc" | "approx")
        || (word.chars().count() == 1 && word.chars().all(|c| c.is_ascii_uppercase()))
}

/// Words of a text: tokens with a letter or digit, citation marks and Markdown syntax left out.
fn count_words(text: &str) -> usize {
    let mut plain = String::with_capacity(text.len());
    let mut last = 0;
    for (s, e, _) in marks(text) {
        plain.push_str(&text[last..s]);
        plain.push(' ');
        last = e;
    }
    plain.push_str(&text[last..]);
    plain
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_words_without_marks_or_syntax() {
        let r = check_voice("- **Acme** charges $900 a month [1, 2].\n- Beta is cheaper [3].");
        assert_eq!(r.words, 8, "{r:?}");
        assert_eq!(r.bullets, 2);
        assert_eq!(r.stray_bold, 0);
        assert!(r.well_formed(), "{r:?}");
    }

    #[test]
    fn longest_paragraph_counts_plain_blocks_and_each_bullet() {
        let text = "One two three.\nFour five.\n\n- a b c d e f\n- g\n\n### Heading words here\n";
        let r = check_voice(text);
        assert_eq!(r.longest_paragraph, 6, "{r:?}");
        assert_eq!(r.headings, 1);
    }

    #[test]
    fn a_wall_of_text_is_one_paragraph() {
        let wall = "word ".repeat(300);
        let r = check_voice(&wall);
        assert_eq!(r.words, 300);
        assert_eq!(r.longest_paragraph, 300);
        assert!(!r.has_structure());
    }

    #[test]
    fn preambles_are_found_at_a_word_boundary() {
        assert_eq!(
            check_voice("Based on the information provided, Acme is cheaper [1].")
                .banned_preamble
                .as_deref(),
            Some("based on")
        );
        assert_eq!(
            check_voice("Here's what we know.")
                .banned_preamble
                .as_deref(),
            Some("here's")
        );
        assert_eq!(check_voice("Surely not.").banned_preamble, None);
        assert_eq!(check_voice("Net 30 [1].").banned_preamble, None);
    }

    #[test]
    fn closings_are_found_in_the_last_paragraph() {
        let r = check_voice("Net 30 [1].\n\nLet me know if you need more.");
        assert_eq!(r.banned_closing.as_deref(), Some("let me know"));
        assert_eq!(check_voice("Net 30 [1].").banned_closing, None);
    }

    #[test]
    fn marks_per_sentence_and_in_a_row() {
        let r = check_voice("Acme is cheaper [1] and faster [2]. Beta is slower [3].");
        assert_eq!(r.max_marks_per_sentence, 2, "{r:?}");
        assert_eq!(r.max_marks_in_a_row, 1);
        let r = check_voice("Acme wins [1][2] or [3, 4].");
        assert_eq!(r.max_marks_in_a_row, 2, "{r:?}");
        let r = check_voice("Acme wins [1] [2] [3].");
        assert_eq!(r.max_marks_in_a_row, 3, "{r:?}");
        // Each bullet is its own unit.
        let r = check_voice("- A [1]\n- B [2]\n- C [3]");
        assert_eq!(r.max_marks_per_sentence, 1, "{r:?}");
    }

    #[test]
    fn a_table_must_be_rectangular() {
        let good = "| Rival | Price |\n|---|---|\n| Acme | $900 [1] |\n| Beta | $700 [2] |";
        let r = check_voice(good);
        assert_eq!(r.tables, 1);
        assert!(r.well_formed(), "{r:?}");
        let bad = "| Rival | Price |\n|---|---|\n| Acme |\n";
        assert!(!check_voice(bad).well_formed());
        let no_delimiter = "| Rival | Price |\n| Acme | $900 |\n";
        assert!(!check_voice(no_delimiter).well_formed());
    }

    #[test]
    fn lists_and_headings_must_be_well_formed() {
        assert!(!check_voice("-\n- a").well_formed());
        assert!(!check_voice("###Acme\n- a").well_formed());
        assert!(!check_voice("#### Acme").well_formed());
        assert!(!check_voice("- **Acme charges more").well_formed());
        assert!(
            check_voice("### Acme\n- **Price:** $900 [1]\n1. step one\n2. step two").well_formed()
        );
    }

    #[test]
    fn bold_is_only_for_the_name_that_starts_a_bullet() {
        assert_eq!(check_voice("- **Acme**: $900 [1]").stray_bold, 0);
        assert_eq!(check_voice("- Acme: **$900** [1]").stray_bold, 1);
        assert_eq!(check_voice("It is **very** cheap [1].").stray_bold, 1);
        assert_eq!(
            check_voice("| **Acme** | $900 |\n|---|---|\n| B | **7** |").stray_bold,
            1
        );
    }

    #[test]
    fn the_voice_text_names_every_rule() {
        for needle in [
            "first",
            "120 words",
            "`- `",
            "`### `",
            "table",
            "Bold only",
            "no preamble",
            "closing summary",
            "more than two numbers in a row",
            "do not retell it",
        ] {
            assert!(VOICE.contains(needle), "VOICE lacks {needle:?}");
        }
    }
}
