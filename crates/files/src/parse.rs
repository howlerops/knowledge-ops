//! Text extraction from untrusted files. Everything here runs on a blocking thread behind
//! `guarded` (a panic or a runaway parser cannot take down the worker) and obeys `Limits`.

use std::io::{Cursor, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use serde_json::Value;

use crate::detect::{Kind, as_text};
use crate::types::Limits;

/// What a parser produced.
#[derive(Debug, PartialEq)]
pub(crate) enum Parsed {
    Text(String),
    /// A readable file with no text in it (a scanned PDF, an empty document).
    NoText(String),
}

/// A parser's failure, in plain language. Never carries file content.
#[derive(Debug, PartialEq)]
pub(crate) struct Failure(pub String);

impl Failure {
    fn new(why: impl Into<String>) -> Self {
        Self(why.into())
    }
}

/// Runs `f` on a blocking thread, catching a panic and giving up after `timeout`.
///
/// A panic inside `f` becomes a `Failure`; the worker thread survives. A parser that does not
/// return in time is abandoned: its thread cannot be killed from outside and finishes (or
/// not) on its own, but the caller is released and the item is marked failed.
pub(crate) async fn guarded<T: Send + 'static>(
    timeout: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    let task = tokio::task::spawn_blocking(move || catch_unwind(AssertUnwindSafe(f)));
    match tokio::time::timeout(timeout, task).await {
        Err(_) => Err(Failure::new("reading the file took too long")),
        Ok(Err(_)) => Err(Failure::new("the file could not be read")),
        Ok(Ok(Err(_))) => Err(Failure::new(
            "the file could not be read (the reader crashed)",
        )),
        Ok(Ok(Ok(v))) => Ok(v),
    }
}

/// Extracts the text of `bytes` of the given kind. Audio, images and archives are not parsed.
pub(crate) fn extract(kind: Kind, bytes: &[u8], limits: &Limits) -> Result<Parsed, Failure> {
    let text = match kind {
        Kind::Text => decoded(bytes)?,
        Kind::Html => html_text(&decoded(bytes)?),
        Kind::Json => json_text(&decoded(bytes)?)?,
        Kind::Csv => csv_text(&decoded(bytes)?),
        Kind::Pdf => pdf_text(bytes, limits)?,
        Kind::Docx => docx_text(bytes, limits)?,
        Kind::Audio | Kind::Video | Kind::Image | Kind::Archive | Kind::Opaque => {
            return Ok(Parsed::NoText(
                "this kind of file has no text to read".to_owned(),
            ));
        }
    };
    let text = tidy(&text);
    if text.len() > limits.max_text_bytes {
        return Err(Failure::new(format!(
            "the text is longer than the {} MB limit",
            limits.max_text_bytes / (1024 * 1024)
        )));
    }
    if text.trim().is_empty() {
        return Ok(Parsed::NoText(match kind {
            Kind::Pdf => {
                "the PDF has no text layer (it looks scanned); reading scans is not supported yet"
                    .to_owned()
            }
            _ => "the file has no text in it".to_owned(),
        }));
    }
    Ok(Parsed::Text(text))
}

fn decoded(bytes: &[u8]) -> Result<String, Failure> {
    as_text(bytes).ok_or_else(|| Failure::new("the file is not readable text"))
}

/// Normalises line ends, drops control characters and collapses runs of blank lines.
pub(crate) fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0;
    for line in text.replace("\r\n", "\n").replace('\r', "\n").lines() {
        let line: String = line
            .chars()
            .filter(|c| !c.is_control() || *c == '\t')
            .collect();
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_owned()
}

// ---- HTML and XML ----------------------------------------------------------------------------

const BLOCK_TAGS: &[&str] = &[
    "p",
    "div",
    "br",
    "li",
    "ul",
    "ol",
    "tr",
    "table",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "section",
    "article",
    "header",
    "footer",
    "blockquote",
    "pre",
    "hr",
    "title",
    "td",
    "th",
];

/// The visible text of an HTML (or XML) document: tags, comments, scripts and styles dropped,
/// the common entities decoded.
pub(crate) fn html_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        out.push_str(&entities(&rest[..lt]));
        rest = &rest[lt..];
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |e| &after[e + 3..]);
            continue;
        }
        let Some(gt) = rest.find('>') else {
            // An unclosed tag: what follows is not text.
            rest = "";
            break;
        };
        let tag = &rest[1..gt];
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        rest = &rest[gt + 1..];
        if (name == "script" || name == "style") && !tag.starts_with('/') {
            let close = format!("</{name}");
            let lower = rest.to_ascii_lowercase();
            rest = lower
                .find(&close)
                .and_then(|i| rest[i..].find('>').map(|g| &rest[i + g + 1..]))
                .unwrap_or("");
            continue;
        }
        if BLOCK_TAGS.contains(&name.as_str()) {
            out.push('\n');
        }
    }
    out.push_str(&entities(rest));
    out
}

fn entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest.find(';').filter(|s| *s <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..semi];
        let decoded = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => name.strip_prefix('#').and_then(|n| {
                let code = match n.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => n.parse().ok(),
                };
                code.and_then(char::from_u32)
            }),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ---- JSON and CSV ----------------------------------------------------------------------------

/// JSON as `path: value` lines, so each leaf reads as a statement.
fn json_text(text: &str) -> Result<String, Failure> {
    let value: Value =
        serde_json::from_str(text).map_err(|_| Failure::new("the JSON is not valid"))?;
    let mut out = String::new();
    flatten(&value, "", 0, &mut out);
    Ok(out)
}

fn flatten(v: &Value, path: &str, depth: usize, out: &mut String) {
    if depth > 32 {
        out.push_str(&format!("{path}: (nested too deeply)\n"));
        return;
    }
    match v {
        Value::Object(map) => {
            for (k, v) in map {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                flatten(v, &p, depth + 1, out);
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                flatten(v, &format!("{path}[{i}]"), depth + 1, out);
            }
        }
        Value::String(s) => out.push_str(&format!("{path}: {s}\n")),
        Value::Null => {}
        other => out.push_str(&format!("{path}: {other}\n")),
    }
}

/// CSV rows. With a header row each line is `column: value; column: value`, otherwise the
/// cells are joined with commas.
fn csv_text(text: &str) -> String {
    let delimiter = if text
        .lines()
        .next()
        .is_some_and(|l| l.contains('\t') && !l.contains(','))
    {
        '\t'
    } else {
        ','
    };
    let rows = csv_rows(text, delimiter);
    let mut it = rows.into_iter();
    let Some(header) = it.next() else {
        return String::new();
    };
    let mut out = String::new();
    for row in it {
        let cells: Vec<String> = row
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.trim().is_empty())
            .map(
                |(i, c)| match header.get(i).filter(|h| !h.trim().is_empty()) {
                    Some(h) => format!("{}: {}", h.trim(), c.trim()),
                    None => c.trim().to_owned(),
                },
            )
            .collect();
        if !cells.is_empty() {
            out.push_str(&cells.join("; "));
            out.push('\n');
        }
    }
    if out.is_empty() {
        // Only a header row: keep it, it is the content.
        out = header.join(", ");
    }
    out
}

fn csv_rows(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            ('"', _) => quoted = !quoted,
            (c, false) if c == delimiter => row.push(std::mem::take(&mut cell)),
            ('\n', false) => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            ('\r', false) => {}
            (c, _) => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|r| r.iter().any(|c| !c.trim().is_empty()));
    rows
}

// ---- PDF -------------------------------------------------------------------------------------

fn pdf_text(bytes: &[u8], limits: &Limits) -> Result<String, Failure> {
    // One stream may inflate to at most the text limit times a generous factor: page content
    // is far larger than the text it shows.
    let stream_limit = limits.max_text_bytes.saturating_mul(8).max(1 << 20);
    let options = lopdf::LoadOptions {
        max_decompressed_size: Some(stream_limit),
        ..lopdf::LoadOptions::default()
    };
    let doc = lopdf::Document::load_mem_with_options(bytes, options)
        .map_err(|_| Failure::new("the PDF could not be opened (damaged or unsupported)"))?;
    if doc.is_encrypted() {
        return Err(Failure::new("the PDF is password protected"));
    }
    let pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    if pages.len() > limits.max_pdf_pages {
        return Err(Failure::new(format!(
            "the PDF has more than {} pages",
            limits.max_pdf_pages
        )));
    }
    let mut out = String::new();
    for page in pages {
        // A page that cannot be read is skipped; the rest of the file still counts.
        if let Ok(text) = doc.extract_text_with_limit(&[page], stream_limit) {
            out.push_str(&text);
            out.push('\n');
        }
        if out.len() > limits.max_text_bytes {
            break;
        }
    }
    Ok(out)
}

// ---- DOCX ------------------------------------------------------------------------------------

/// Most parts a DOCX container may hold.
const MAX_ZIP_ENTRIES: usize = 10_000;

fn docx_text(bytes: &[u8], limits: &Limits) -> Result<String, Failure> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|_| Failure::new("the document could not be opened (damaged)"))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(Failure::new("the document holds too many parts"));
    }
    // Declared sizes catch the obvious bombs without decompressing anything; the read below
    // is capped as well, because a declared size can lie.
    let mut declared: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|_| Failure::new("the document could not be opened (damaged)"))?;
        declared = declared.saturating_add(entry.size());
        if entry.size()
            > entry
                .compressed_size()
                .max(1)
                .saturating_mul(limits.max_zip_ratio)
            && entry.size() > 64 * 1024
        {
            return Err(Failure::new(format!(
                "the document expands more than {} times when opened and was refused",
                limits.max_zip_ratio
            )));
        }
    }
    let total_cap = (limits.max_bytes as u64).saturating_mul(limits.max_zip_ratio);
    if declared > total_cap {
        return Err(Failure::new(
            "the document is too large when opened and was refused",
        ));
    }
    let part_cap = (limits.max_text_bytes as u64)
        .saturating_mul(8)
        .max(1 << 20);
    let mut xml = Vec::new();
    {
        let entry = archive
            .by_name("word/document.xml")
            .map_err(|_| Failure::new("the document has no main text part"))?;
        entry
            .take(part_cap + 1)
            .read_to_end(&mut xml)
            .map_err(|_| Failure::new("the document could not be read (damaged)"))?;
    }
    if xml.len() as u64 > part_cap {
        return Err(Failure::new(
            "the document's text part is too large and was refused",
        ));
    }
    docx_xml_text(&xml, limits.max_text_bytes)
}

/// The paragraph text of WordprocessingML: `w:t` runs, tabs, breaks and paragraph ends.
fn docx_xml_text(xml: &[u8], max: usize) -> Result<String, Failure> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Err(_) => return Err(Failure::new("the document's text part is damaged")),
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "t" => in_text = true,
                "tab" => out.push('\t'),
                "br" | "cr" => out.push('\n'),
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                "tab" => out.push('\t'),
                "br" | "cr" => out.push('\n'),
                _ => {}
            },
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "t" => in_text = false,
                "p" => out.push('\n'),
                _ => {}
            },
            Ok(Event::Text(t)) if in_text => out.push_str(&t.xml10_content()),
            Ok(Event::GeneralRef(r)) if in_text => match r.resolve_char_ref() {
                Ok(Some(c)) => out.push(c),
                _ => match &*r {
                    "amp" => out.push('&'),
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    "quot" => out.push('"'),
                    "apos" => out.push('\''),
                    _ => {}
                },
            },
            Ok(_) => {}
        }
        buf.clear();
        if out.len() > max.saturating_mul(2) {
            return Err(Failure::new("the text is longer than the limit"));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn limits() -> Limits {
        Limits::default()
    }

    #[test]
    fn html_drops_markup_scripts_and_decodes_entities() {
        let html = "<html><head><title>T</title><style>p{}</style></head><body><p>Fish &amp; chips</p><script>alert(1)</script><!-- c --><p>Done&#33;</p></body></html>";
        let text = tidy(&html_text(html));
        assert!(text.contains("Fish & chips"), "{text}");
        assert!(text.contains("Done!"));
        assert!(!text.contains("alert") && !text.contains("p{}") && !text.contains("<"));
    }

    #[test]
    fn csv_uses_the_header_and_respects_quotes() {
        let text = csv_text("name,price\n\"Acme, Inc\",10\nInitech,\"2\"\"5\"\n");
        assert_eq!(
            text,
            "name: Acme, Inc; price: 10\nname: Initech; price: 2\"5\n"
        );
    }

    #[test]
    fn json_becomes_path_lines() {
        let text = json_text(r#"{"a":{"b":[1,"x"]},"c":null}"#).unwrap_or_default();
        assert_eq!(text, "a.b[0]: 1\na.b[1]: x\n");
    }

    #[test]
    fn a_panic_in_a_parser_is_a_failure_not_a_crash() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let out: Result<(), Failure> = rt.block_on(guarded(Duration::from_secs(5), || {
            let v: Vec<u8> = Vec::new();
            if v.is_empty() {
                panic!("parser bug");
            }
        }));
        assert!(out.is_err());
        // The runtime and its blocking pool are still usable.
        let ok = rt.block_on(guarded(Duration::from_secs(5), || 7));
        assert_eq!(ok, Ok(7));
    }

    #[test]
    fn a_stuck_parser_is_abandoned_after_the_timeout() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let out = rt.block_on(guarded(Duration::from_millis(50), move || {
            // Waits until the test lets it go, so the thread does not outlive the test.
            let _ = rx.recv();
        }));
        assert!(out.is_err());
        let _ = tx.send(());
    }

    #[test]
    fn oversized_text_is_a_failure_not_a_truncation() {
        let l = Limits {
            max_text_bytes: 100,
            ..limits()
        };
        let big = "word ".repeat(100);
        assert!(extract(Kind::Text, big.as_bytes(), &l).is_err());
    }
}
