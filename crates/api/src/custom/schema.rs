//! The schema of each kind of customisation item (spec 0098), as an allow-list in code.
//!
//! Nothing here is ever evaluated, rendered as markup or fetched. A document is accepted only
//! if every key is a known name and every value has the exact shape its name allows; anything
//! else is refused with the JSON pointer of the offending part. Numbers are integers only (so
//! the content hash never depends on float formatting).
//!
//! The ids below are the real ones of the shipped UI (`apps/ui`): theme token names from
//! `theme.json` and `nsh.json`, screen ids from `state/router.ts`, panels from `App.tsx`.
//! Adding an id is a one-line change here; removing one makes older items "skipped" in
//! `GET /v1/custom/effective` instead of breaking the app.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

/// Largest content, as compact JSON.
pub const MAX_CONTENT_BYTES: usize = 64 * 1024;
/// Longest item name, in characters.
pub const MAX_NAME_CHARS: usize = 64;

/// Screen ids (`Screen` in `state/router.ts`).
pub const SCREENS: &[&str] = &[
    "ask",
    "interview",
    "vault",
    "questions",
    "conflicts",
    "ontology",
    "ledger",
    "memory",
    "settings",
];
/// Panel (region) ids of the shell.
pub const PANELS: &[&str] = &[
    "topbar", "sidebar", "main", "thread", "composer", "evidence",
];

/// Command ids a key chord may be bound to.
pub const COMMANDS: &[&str] = &[
    "nav.ask",
    "nav.interview",
    "nav.vault",
    "nav.questions",
    "nav.conflicts",
    "nav.ontology",
    "nav.ledger",
    "nav.memory",
    "nav.settings",
    "thread.new",
    "composer.focus",
    "sidebar.toggle",
    "evidence.toggle",
];

/// Colour tokens of `theme.json` (`light` and `dark`).
pub const COLOUR_TOKENS: &[&str] = &[
    "bg",
    "surface",
    "surface-2",
    "border",
    "text",
    "text-2",
    "accent",
    "accent-soft",
    "on-accent",
    "warn",
    "warn-soft",
    "danger",
    "danger-soft",
    "ok",
    "background",
    "foreground",
];
/// Length tokens of the `theme` group.
pub const LENGTH_TOKENS: &[&str] = &[
    "radius",
    "radius-control",
    "radius-card",
    "radius-bubble",
    "radius-composer",
];
/// Font-stack tokens of the `theme` group.
pub const FONT_TOKENS: &[&str] = &["font-sans", "font-mono"];
const THEME_GROUPS: &[&str] = &["theme", "light", "dark"];

/// Generic and system font families a stack may name without quotes.
const FONT_KEYWORDS: &[&str] = &[
    "system-ui",
    "ui-sans-serif",
    "ui-serif",
    "ui-monospace",
    "ui-rounded",
    "sans-serif",
    "serif",
    "monospace",
    "cursive",
    "fantasy",
    "-apple-system",
    "BlinkMacSystemFont",
    "SFMono-Regular",
];

const KEY_NAMES: &[&str] = &[
    "enter",
    "escape",
    "tab",
    "space",
    "backspace",
    "delete",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "plus",
];
const KEY_PUNCT: &[char] = &['/', ',', '.', ';', '[', ']', '-', '=', '?'];
const MODIFIERS: &[&str] = &["mod", "ctrl", "alt", "shift", "meta"];

const MAX_LAYOUT_DEPTH: usize = 6;
const MAX_LAYOUT_NODES: usize = 64;
const MAX_SIZE: i64 = 2000;
const MAX_GROW: i64 = 12;

/// What a `settings` key holds.
enum Setting {
    Bool,
    Int(i64, i64),
    Enum(&'static [&'static str]),
}

const SETTINGS: &[(&str, Setting)] = &[
    ("theme_mode", Setting::Enum(&["system", "light", "dark"])),
    ("density", Setting::Enum(&["compact", "comfortable"])),
    ("text_size", Setting::Enum(&["small", "medium", "large"])),
    ("ui_scale_percent", Setting::Int(80, 150)),
    ("sidebar_collapsed", Setting::Bool),
    ("reduce_motion", Setting::Bool),
    ("send_on_enter", Setting::Bool),
    (
        "start_screen",
        Setting::Enum(&[
            "ask",
            "interview",
            "vault",
            "questions",
            "conflicts",
            "ontology",
            "ledger",
            "memory",
        ]),
    ),
];

/// The built-in value of each setting (the last source in the precedence order).
pub fn builtin_settings() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("theme_mode".into(), Value::from("system"));
    m.insert("density".into(), Value::from("comfortable"));
    m.insert("text_size".into(), Value::from("medium"));
    m.insert("ui_scale_percent".into(), Value::from(100));
    m.insert("sidebar_collapsed".into(), Value::from(false));
    m.insert("reduce_motion".into(), Value::from(false));
    m.insert("send_on_enter".into(), Value::from(true));
    m.insert("start_screen".into(), Value::from("ask"));
    m
}

/// The built-in key bindings.
pub fn builtin_keys() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("composer.focus".into(), Value::from("/"));
    m
}

/// The four kinds of item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Settings,
    Keys,
    Theme,
    Layout,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Settings, Kind::Keys, Kind::Theme, Kind::Layout];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Settings => "settings",
            Kind::Keys => "keys",
            Kind::Theme => "theme",
            Kind::Layout => "layout",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// `true`: merged key by key; `false`: taken whole from the highest source.
    pub fn merges_by_key(self) -> bool {
        !matches!(self, Kind::Layout)
    }
}

/// Why a document was refused, and where.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{path}: {reason}")]
pub struct Invalid {
    /// JSON pointer into the document (`/light/accent`); empty for the document itself.
    pub path: String,
    pub reason: &'static str,
}

fn bad(path: &str, reason: &'static str) -> Invalid {
    Invalid {
        path: path.to_owned(),
        reason,
    }
}

/// A key as it may appear in a pointer: unknown keys are echoed only in a harmless alphabet
/// and a bounded length (the pointer goes back to the author, nowhere else).
fn seg(key: &str) -> String {
    let clean: String = key
        .chars()
        .take(48)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':') {
                c
            } else {
                '?'
            }
        })
        .collect();
    clean
}

fn child(path: &str, key: &str) -> String {
    format!("{path}/{}", seg(key))
}

/// The text that could be markup, script or a fetch. Refused anywhere, in a key or a value.
pub fn dangerous(s: &str) -> Option<&'static str> {
    let lower = s.to_ascii_lowercase();
    if s.chars().any(|c| c.is_control()) {
        return Some("control characters are not allowed");
    }
    if s.contains('<') || s.contains('>') {
        return Some("markup is not allowed");
    }
    let squeezed: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    if squeezed.contains("javascript:") || squeezed.contains("vbscript:") {
        return Some("javascript: is not allowed");
    }
    if squeezed.contains("url(") || squeezed.contains("image-set(") {
        return Some("url( is not allowed");
    }
    if squeezed.contains("data:") || squeezed.contains("://") || squeezed.contains("@import") {
        return Some("URLs are not allowed");
    }
    if squeezed.contains("expression(") || s.contains('\\') || squeezed.contains("&#") {
        return Some("this text is not allowed");
    }
    None
}

fn text<'a>(path: &str, v: &'a Value) -> Result<&'a str, Invalid> {
    let s = v.as_str().ok_or_else(|| bad(path, "must be a string"))?;
    if let Some(reason) = dangerous(s) {
        return Err(bad(path, reason));
    }
    Ok(s)
}

fn object<'a>(path: &str, v: &'a Value) -> Result<&'a Map<String, Value>, Invalid> {
    v.as_object().ok_or_else(|| bad(path, "must be an object"))
}

/// An item name: 1 to 64 characters of letters, digits, space, dot, dash, underscore.
pub fn check_name(name: &str) -> Result<(), Invalid> {
    if let Some(reason) = dangerous(name) {
        return Err(bad("/name", reason));
    }
    let n = name.chars().count();
    if n == 0 || n > MAX_NAME_CHARS || name.trim() != name {
        return Err(bad(
            "/name",
            "must be 1 to 64 characters, no leading or trailing space",
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_'))
    {
        return Err(bad(
            "/name",
            "may hold letters, digits, space, dot, dash and underscore only",
        ));
    }
    Ok(())
}

/// Validates `content` for `kind`. Paths are relative to the content.
pub fn validate(kind: Kind, content: &Value) -> Result<(), Invalid> {
    if serde_json::to_vec(content).map_or(true, |b| b.len() > MAX_CONTENT_BYTES) {
        return Err(bad("", "content is larger than 64 KiB"));
    }
    match kind {
        Kind::Settings => settings(content),
        Kind::Keys => keys(content),
        Kind::Theme => theme(content),
        Kind::Layout => layout(content),
    }
}

fn settings(content: &Value) -> Result<(), Invalid> {
    for (k, v) in object("", content)? {
        let path = child("", k);
        if let Some(reason) = dangerous(k) {
            return Err(bad(&path, reason));
        }
        let Some((_, kind)) = SETTINGS.iter().find(|(name, _)| name == k) else {
            return Err(bad(&path, "unknown setting"));
        };
        match kind {
            Setting::Bool => {
                if !v.is_boolean() {
                    return Err(bad(&path, "must be true or false"));
                }
            }
            Setting::Int(lo, hi) => match v.as_i64() {
                Some(n) if (*lo..=*hi).contains(&n) => {}
                _ => return Err(bad(&path, "must be an integer in the allowed range")),
            },
            Setting::Enum(allowed) => {
                let s = text(&path, v)?;
                if !allowed.contains(&s) {
                    return Err(bad(&path, "not one of the allowed values"));
                }
            }
        }
    }
    Ok(())
}

fn chord(path: &str, s: &str) -> Result<(), Invalid> {
    if s.len() > 40 {
        return Err(bad(path, "not a key chord"));
    }
    let parts: Vec<&str> = s.split('+').collect();
    let Some((key, mods)) = parts.split_last() else {
        return Err(bad(path, "not a key chord"));
    };
    let mut seen = BTreeSet::new();
    for m in mods {
        if !MODIFIERS.contains(m) || !seen.insert(*m) {
            return Err(bad(path, "unknown or repeated modifier"));
        }
    }
    let mut chars = key.chars();
    let single = match (chars.next(), chars.next()) {
        (Some(c), None) => c.is_ascii_lowercase() || c.is_ascii_digit() || KEY_PUNCT.contains(&c),
        _ => false,
    };
    let function = key
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n))
        && !key.starts_with("f0")
        && key.chars().skip(1).all(|c| c.is_ascii_digit());
    if single || function || KEY_NAMES.contains(key) {
        Ok(())
    } else {
        Err(bad(path, "unknown key"))
    }
}

fn keys(content: &Value) -> Result<(), Invalid> {
    let mut used: BTreeSet<&str> = BTreeSet::new();
    for (k, v) in object("", content)? {
        let path = child("", k);
        if let Some(reason) = dangerous(k) {
            return Err(bad(&path, reason));
        }
        if !COMMANDS.contains(&k.as_str()) {
            return Err(bad(&path, "unknown command id"));
        }
        if v.is_null() {
            continue; // unbinds the command
        }
        let s = text(&path, v)?;
        chord(&path, s)?;
        if !used.insert(s) {
            return Err(bad(&path, "this chord is already bound in this item"));
        }
    }
    Ok(())
}

fn colour(path: &str, s: &str) -> Result<(), Invalid> {
    let hex = s
        .strip_prefix('#')
        .ok_or_else(|| bad(path, "must be a hex colour such as #3B4CCA"))?;
    if matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(bad(path, "must be a hex colour such as #3B4CCA"))
    }
}

fn length(path: &str, s: &str) -> Result<(), Invalid> {
    if s == "0" {
        return Ok(());
    }
    let (num, max) = if let Some(n) = s.strip_suffix("px") {
        (n, 64.0)
    } else if let Some(n) = s.strip_suffix("rem").or_else(|| s.strip_suffix("em")) {
        (n, 8.0)
    } else {
        return Err(bad(path, "must be a length in px, rem or em"));
    };
    let (whole, frac) = num.split_once('.').unwrap_or((num, ""));
    let ok_digits = !whole.is_empty()
        && whole.len() <= 3
        && frac.len() <= 2
        && whole.chars().all(|c| c.is_ascii_digit())
        && frac.chars().all(|c| c.is_ascii_digit());
    match num.parse::<f64>() {
        Ok(n) if ok_digits && n <= max => Ok(()),
        _ => Err(bad(path, "must be a small length in px, rem or em")),
    }
}

fn font_stack(path: &str, s: &str) -> Result<(), Invalid> {
    if s.len() > 200 {
        return Err(bad(path, "font stack is too long"));
    }
    let entries: Vec<&str> = s.split(',').map(str::trim).collect();
    if entries.is_empty() || entries.len() > 8 {
        return Err(bad(path, "a font stack has 1 to 8 families"));
    }
    for e in entries {
        let ok = if let Some(inner) = e.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
            family(inner, true)
        } else {
            FONT_KEYWORDS.contains(&e) || family(e, false)
        };
        if !ok {
            return Err(bad(path, "not a plain list of font families"));
        }
    }
    Ok(())
}

fn family(name: &str, quoted: bool) -> bool {
    let n = name.chars().count();
    n > 0
        && n <= 40
        && name.trim() == name
        && name.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_') || (quoted && c == '.')
        })
}

fn theme(content: &Value) -> Result<(), Invalid> {
    for (group, tokens) in object("", content)? {
        let gpath = child("", group);
        if let Some(reason) = dangerous(group) {
            return Err(bad(&gpath, reason));
        }
        if !THEME_GROUPS.contains(&group.as_str()) {
            return Err(bad(&gpath, "unknown theme group (theme, light or dark)"));
        }
        for (token, v) in object(&gpath, tokens)? {
            let path = child(&gpath, token);
            if let Some(reason) = dangerous(token) {
                return Err(bad(&path, reason));
            }
            let t = token.as_str();
            if group == "theme" {
                if LENGTH_TOKENS.contains(&t) {
                    length(&path, text(&path, v)?)?;
                } else if FONT_TOKENS.contains(&t) {
                    font_stack(&path, text(&path, v)?)?;
                } else {
                    return Err(bad(&path, "unknown theme token"));
                }
            } else if COLOUR_TOKENS.contains(&t) {
                colour(&path, text(&path, v)?)?;
            } else {
                return Err(bad(&path, "unknown colour token"));
            }
        }
    }
    Ok(())
}

fn layout(content: &Value) -> Result<(), Invalid> {
    let obj = object("", content)?;
    for k in obj.keys() {
        if k != "root" {
            return Err(bad(&child("", k), "unknown field"));
        }
    }
    let root = obj.get("root").ok_or_else(|| bad("/root", "missing"))?;
    let mut seen = BTreeSet::new();
    let mut count = 0;
    layout_node("/root", root, 1, &mut seen, &mut count)
}

fn layout_node(
    path: &str,
    v: &Value,
    depth: usize,
    seen: &mut BTreeSet<String>,
    count: &mut usize,
) -> Result<(), Invalid> {
    if depth > MAX_LAYOUT_DEPTH {
        return Err(bad(path, "nested too deeply"));
    }
    *count += 1;
    if *count > MAX_LAYOUT_NODES {
        return Err(bad(path, "too many nodes"));
    }
    let obj = object(path, v)?;
    for k in obj.keys() {
        if !matches!(
            k.as_str(),
            "id" | "size" | "grow" | "direction" | "children"
        ) {
            return Err(bad(&child(path, k), "unknown field"));
        }
    }
    let idp = child(path, "id");
    let id = text(&idp, obj.get("id").ok_or_else(|| bad(&idp, "missing"))?)?;
    let is_screen = SCREENS.contains(&id);
    if !is_screen && !PANELS.contains(&id) {
        return Err(bad(&idp, "unknown screen or panel id"));
    }
    if !seen.insert(id.to_owned()) {
        return Err(bad(&idp, "each id may appear once"));
    }
    for (name, max) in [("size", MAX_SIZE), ("grow", MAX_GROW)] {
        if let Some(n) = obj.get(name) {
            let p = child(path, name);
            match n.as_i64() {
                Some(n) if (0..=max).contains(&n) => {}
                _ => return Err(bad(&p, "must be a whole number in the allowed range")),
            }
        }
    }
    if let Some(d) = obj.get("direction") {
        let p = child(path, "direction");
        if !matches!(text(&p, d)?, "row" | "column") {
            return Err(bad(&p, "must be row or column"));
        }
    }
    if let Some(children) = obj.get("children") {
        let p = child(path, "children");
        if is_screen {
            return Err(bad(&p, "a screen cannot have children"));
        }
        let list = children
            .as_array()
            .ok_or_else(|| bad(&p, "must be a list"))?;
        for (i, c) in list.iter().enumerate() {
            layout_node(&format!("{p}/{i}"), c, depth + 1, seen, count)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    #[test]
    fn chords() {
        for ok in [
            "/",
            "mod+k",
            "ctrl+shift+f12",
            "alt+enter",
            "meta+plus",
            "[",
            "mod+,",
        ] {
            assert!(chord("", ok).is_ok(), "{ok}");
        }
        for no in [
            "",
            "mod+",
            "k+mod",
            "ctrl+ctrl+k",
            "f13",
            "f0",
            "f1x",
            "A",
            "mod+<",
            "ctrl+\\",
            "hyper+k",
        ] {
            assert!(chord("", no).is_err(), "{no}");
        }
    }

    #[test]
    fn lengths_and_fonts() {
        assert!(length("", "12px").is_ok());
        assert!(length("", "0.5rem").is_ok());
        assert!(length("", "999px").is_err());
        assert!(length("", "1e3px").is_err());
        assert!(font_stack("", "system-ui, 'Segoe UI', sans-serif").is_ok());
        assert!(font_stack("", "Inter; color:red").is_err());
    }

    #[test]
    fn theme_and_layout_shapes() {
        assert!(
            validate(
                Kind::Theme,
                &json!({"light": {"accent": "#D6336C"}, "theme": {"radius": "10px"}})
            )
            .is_ok()
        );
        let e = validate(Kind::Theme, &json!({"light": {"accent": "red"}})).unwrap_err();
        assert_eq!(e.path, "/light/accent");
        let l = json!({"root": {"id": "main", "direction": "row", "children": [{"id": "sidebar", "size": 200}, {"id": "ask", "grow": 1}]}});
        assert!(validate(Kind::Layout, &l).is_ok());
        let dup =
            json!({"root": {"id": "main", "children": [{"id": "sidebar"}, {"id": "sidebar"}]}});
        assert_eq!(
            validate(Kind::Layout, &dup).unwrap_err().path,
            "/root/children/1/id"
        );
    }
}
