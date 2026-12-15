//! File type from content. The name and the declared type are hints for telling text formats
//! apart (a `.csv` of plain text), never a reason to treat bytes as a format they are not.

use std::io::Cursor;

/// What the parser should do with a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Text,
    Html,
    Json,
    Csv,
    Pdf,
    Docx,
    Audio,
    /// MP4, QuickTime, WebM or Matroska video: its sound is transcribed with times and key
    /// frames are taken (spec 0214).
    Video,
    /// Stored, no text in v1.
    Image,
    /// An archive or office file other than DOCX: stored, never unpacked.
    Archive,
    Opaque,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Detected {
    pub mime: String,
    pub kind: Kind,
}

fn d(mime: &str, kind: Kind) -> Detected {
    Detected {
        mime: mime.to_owned(),
        kind,
    }
}

const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

pub(crate) fn detect(name: &str, declared: Option<&str>, bytes: &[u8]) -> Detected {
    if let Some(found) = by_magic(declared, bytes) {
        return found;
    }
    match as_text(bytes) {
        Some(text) => text_kind(name, &text),
        None => d("application/octet-stream", Kind::Opaque),
    }
}

fn starts(bytes: &[u8], magic: &[u8]) -> bool {
    bytes.len() >= magic.len() && &bytes[..magic.len()] == magic
}

fn at(bytes: &[u8], offset: usize, magic: &[u8]) -> bool {
    bytes.len() >= offset + magic.len() && &bytes[offset..offset + magic.len()] == magic
}

fn by_magic(declared: Option<&str>, b: &[u8]) -> Option<Detected> {
    // PDF: the header may be preceded by a little junk.
    let head = &b[..b.len().min(1024)];
    if head.windows(5).any(|w| w == b"%PDF-") {
        return Some(d("application/pdf", Kind::Pdf));
    }
    if starts(b, b"\x89PNG\r\n\x1a\n") {
        return Some(d("image/png", Kind::Image));
    }
    if starts(b, b"\xFF\xD8\xFF") {
        return Some(d("image/jpeg", Kind::Image));
    }
    if starts(b, b"GIF87a") || starts(b, b"GIF89a") {
        return Some(d("image/gif", Kind::Image));
    }
    if starts(b, b"RIFF") && at(b, 8, b"WEBP") {
        return Some(d("image/webp", Kind::Image));
    }
    if starts(b, b"II*\0") || starts(b, b"MM\0*") {
        return Some(d("image/tiff", Kind::Image));
    }
    if starts(b, b"RIFF") && at(b, 8, b"WAVE") {
        return Some(d("audio/wav", Kind::Audio));
    }
    if starts(b, b"OggS") {
        return Some(d("audio/ogg", Kind::Audio));
    }
    if starts(b, b"fLaC") {
        return Some(d("audio/flac", Kind::Audio));
    }
    if starts(b, b"ID3") || mpeg_frame(b) {
        return Some(d("audio/mpeg", Kind::Audio));
    }
    if let Some(found) = media_kind(declared, b) {
        return Some(found);
    }
    if starts(b, b"PK\x03\x04") || starts(b, b"PK\x05\x06") {
        return Some(zip_kind(b));
    }
    if starts(b, b"\x1f\x8b") {
        return Some(d("application/gzip", Kind::Archive));
    }
    if starts(b, b"7z\xBC\xAF\x27\x1C") {
        return Some(d("application/x-7z-compressed", Kind::Archive));
    }
    if starts(b, b"Rar!\x1A\x07") {
        return Some(d("application/vnd.rar", Kind::Archive));
    }
    if at(b, 257, b"ustar") {
        return Some(d("application/x-tar", Kind::Archive));
    }
    None
}

/// MP4 and QuickTime (an `ftyp` box), WebM and Matroska (an EBML header). Only the first few
/// dozen bytes are looked at, so a prefix of a large file is enough.
pub(crate) fn media_kind(declared: Option<&str>, b: &[u8]) -> Option<Detected> {
    if at(b, 4, b"ftyp") {
        return Some(if at(b, 8, b"M4A ") || at(b, 8, b"M4B ") {
            d("audio/mp4", Kind::Audio)
        } else if at(b, 8, b"qt  ") {
            d("video/quicktime", Kind::Video)
        } else {
            d("video/mp4", Kind::Video)
        });
    }
    if starts(b, b"\x1A\x45\xDF\xA3") {
        // Matroska/WebM holds audio or video; the declared type only settles which.
        let audio = declared.is_some_and(|m| m.trim().to_ascii_lowercase().starts_with("audio/"));
        if audio {
            return Some(d("audio/webm", Kind::Audio));
        }
        // The EBML header names the document type near the start.
        let head = &b[..b.len().min(64)];
        let matroska = head.windows(8).any(|w| w == b"matroska");
        return Some(if matroska {
            d("video/x-matroska", Kind::Video)
        } else {
            d("video/webm", Kind::Video)
        });
    }
    None
}

/// An MPEG audio frame header: 11 bits of sync, a real version and layer.
fn mpeg_frame(b: &[u8]) -> bool {
    b.len() >= 4
        && b[0] == 0xFF
        && b[1] & 0xE0 == 0xE0
        && (b[1] >> 3) & 0b11 != 0b01
        && (b[1] >> 1) & 0b11 != 0b00
        && b[2] >> 4 != 0b1111
}

/// DOCX is a zip with a main document part; every other zip is an archive and is not opened
/// further. Only the central directory is read, nothing is decompressed.
fn zip_kind(b: &[u8]) -> Detected {
    let Ok(archive) = zip::ZipArchive::new(Cursor::new(b)) else {
        return d("application/zip", Kind::Archive);
    };
    let has = |n: &str| {
        archive
            .file_names()
            .any(|f| matches!(f, Ok(ref c) if c == n))
    };
    if has("[Content_Types].xml") && has("word/document.xml") {
        return d(DOCX_MIME, Kind::Docx);
    }
    if has("[Content_Types].xml") && has("xl/workbook.xml") {
        return d(
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            Kind::Archive,
        );
    }
    if has("[Content_Types].xml") && has("ppt/presentation.xml") {
        return d(
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            Kind::Archive,
        );
    }
    d("application/zip", Kind::Archive)
}

/// The text of the bytes, if they are text: UTF-8 (with or without a byte-order mark) or
/// UTF-16 with a byte-order mark; no NUL bytes and few control characters otherwise.
pub(crate) fn as_text(b: &[u8]) -> Option<String> {
    if starts(b, b"\xFF\xFE") || starts(b, b"\xFE\xFF") {
        let little = b[0] == 0xFF;
        let units = b[2..].as_chunks::<2>().0.iter().map(|p| {
            if little {
                u16::from_le_bytes([p[0], p[1]])
            } else {
                u16::from_be_bytes([p[0], p[1]])
            }
        });
        let text: String = char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .ok()?;
        return mostly_printable(&text).then_some(text);
    }
    let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b);
    if b.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(b).ok()?;
    mostly_printable(text).then(|| text.to_owned())
}

fn mostly_printable(text: &str) -> bool {
    let total = text.chars().count().max(1);
    let bad = text
        .chars()
        .filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\u{c}'))
        .count();
    bad * 20 <= total
}

fn text_kind(name: &str, text: &str) -> Detected {
    let head: String = text.trim_start().chars().take(1024).collect();
    let lower = head.to_ascii_lowercase();
    if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
        return d("text/html", Kind::Html);
    }
    if lower.starts_with("<?xml") || lower.starts_with("<svg") {
        return d("application/xml", Kind::Html);
    }
    let first = head.chars().next();
    if matches!(first, Some('{' | '[')) && serde_json::from_str::<serde_json::Value>(text).is_ok() {
        return d("application/json", Kind::Json);
    }
    let name = name.to_ascii_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let first_line = text.lines().next().unwrap_or("");
    match ext {
        "csv" if first_line.contains(',') => d("text/csv", Kind::Csv),
        "tsv" if first_line.contains('\t') => d("text/tab-separated-values", Kind::Csv),
        "md" | "markdown" => d("text/markdown", Kind::Text),
        _ => d("text/plain", Kind::Text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pdf_named_txt_is_a_pdf_and_text_named_pdf_is_text() {
        assert_eq!(
            detect("notes.txt", Some("text/plain"), b"%PDF-1.4\n...").kind,
            Kind::Pdf
        );
        let t = detect("report.pdf", Some("application/pdf"), b"just words\n");
        assert_eq!(t.kind, Kind::Text);
        assert_eq!(t.mime, "text/plain");
    }

    #[test]
    fn binary_that_is_not_known_is_opaque() {
        assert_eq!(
            detect("a.txt", None, &[0, 1, 2, 3, 0, 0, 9]).kind,
            Kind::Opaque
        );
        assert_eq!(
            detect("a.txt", None, b"\xC0\xC1 not utf8").kind,
            Kind::Opaque
        );
    }

    #[test]
    fn utf16_with_a_mark_is_text() {
        let mut b = vec![0xFF, 0xFE];
        for u in "héllo".encode_utf16() {
            b.extend(u.to_le_bytes());
        }
        assert_eq!(as_text(&b).as_deref(), Some("héllo"));
    }

    #[test]
    fn videos_are_told_apart_from_audio_by_their_headers() {
        let mp4 = b"\0\0\0\x18ftypisom\0\0\x02\0isomiso2";
        assert_eq!(detect("a", None, mp4).kind, Kind::Video);
        assert_eq!(detect("a", None, mp4).mime, "video/mp4");
        let mov = b"\0\0\0\x14ftypqt  \0\0\x02\0qt  ";
        assert_eq!(detect("a", None, mov).mime, "video/quicktime");
        let m4a = b"\0\0\0\x18ftypM4A \0\0\x02\0isom";
        assert_eq!(detect("a", None, m4a).kind, Kind::Audio);
        let webm = b"\x1A\x45\xDF\xA3\x9f\x42\x86\x81\x01\x42\x82\x84webm";
        assert_eq!(detect("a", None, webm).mime, "video/webm");
        assert_eq!(detect("a", Some("audio/webm"), webm).kind, Kind::Audio);
        let mkv = b"\x1A\x45\xDF\xA3\xa3\x42\x86\x81\x01\x42\x82\x88matroska";
        assert_eq!(detect("a", None, mkv).mime, "video/x-matroska");
    }
}
