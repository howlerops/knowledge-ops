//! Typed blocks inside an answer (spec 0206): `table`, `chart`, `figures` and `steps`.
//!
//! A block is a fenced code block inside `Answered.text`, on its own lines, whose info string is
//! `ko:<type>` and whose body is one JSON object (the wire format of spec 0206). Everything
//! here is data only: no code, no HTML, no URLs. The model writes the fences; the server
//! parses and validates every one of them ([`sanitize_blocks`]) and replaces what is not
//! valid with a Markdown fallback ([`render_fallback`]) or removes it, so what reaches a
//! reader is always a valid block or plain Markdown.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize};

/// The only block version.
pub const BLOCK_VERSION: u64 = 1;
/// Largest fence body read at all, in bytes.
pub const MAX_BODY_BYTES: usize = 65_536;
/// Blocks an answer may keep; further valid ones fall back to Markdown.
pub const MAX_BLOCKS: usize = 2;
pub const MAX_COLUMNS: usize = 8;
pub const MAX_ROWS: usize = 50;
pub const MAX_SERIES: usize = 6;
pub const MAX_X_VALUES: usize = 60;
pub const MAX_FIGURES: usize = 4;
pub const MIN_STEPS: usize = 2;
pub const MAX_STEPS: usize = 12;
/// Citation numbers in one `cite`.
pub const MAX_CITE: usize = 12;
const MAX_TITLE: usize = 120;
const MAX_NOTE: usize = 240;
const MAX_LABEL: usize = 60;
const MAX_CELL: usize = 120;
const MAX_UNIT: usize = 24;
const MAX_DETAIL: usize = 240;
const MAX_VALUE: usize = 40;
const MAX_KEY: usize = 32;

/// Why a block is not valid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BlockError {
    #[error("the fence is never closed")]
    Unclosed,
    #[error("the body is {0} bytes, over the limit")]
    TooLarge(usize),
    #[error("unknown block type `{0}`")]
    UnknownType(String),
    #[error("not a block: {0}")]
    Json(String),
    #[error("block version {0} is not supported")]
    Version(u64),
    #[error("the fence says `{fence}` but the body says `{body}`")]
    TypeMismatch { fence: String, body: String },
    #[error("over a limit: {0}")]
    Limit(String),
    #[error("inconsistent: {0}")]
    Shape(String),
    #[error("not plain data: {0}")]
    Unsafe(String),
    #[error("citation: {0}")]
    Cite(String),
    #[error("number not in the cited statements: {0}")]
    Number(String),
}

/// One typed block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Table(TableBlock),
    Chart(ChartBlock),
    Figures(FiguresBlock),
    Steps(StepsBlock),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableBlock {
    pub v: u64,
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub columns: Vec<TableColumn>,
    pub rows: Vec<TableRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableColumn {
    pub key: String,
    pub label: String,
    pub kind: ColumnKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnKind {
    Text,
    Number,
    Money,
    Percent,
    Date,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableRow {
    /// Column key to value; a missing key or `null` is an empty cell.
    pub cells: BTreeMap<String, Option<CellValue>>,
    #[serde(default)]
    pub cite: Vec<usize>,
}

/// A table cell: text or a number.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum CellValue {
    Number(f64),
    Text(String),
}

impl Serialize for CellValue {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            CellValue::Number(n) => serialize_number(*n, s),
            CellValue::Text(t) => s.serialize_str(t),
        }
    }
}

/// A whole number is written as one (`900`, not `900.0`).
fn serialize_number<S: serde::Serializer>(n: f64, s: S) -> Result<S::Ok, S::Error> {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        s.serialize_i64(n as i64)
    } else {
        s.serialize_f64(n)
    }
}

fn serialize_values<S: serde::Serializer>(v: &[Option<f64>], s: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeSeq;
    let mut seq = s.serialize_seq(Some(v.len()))?;
    for n in v {
        match n {
            Some(n) => seq.serialize_element(&Whole(*n))?,
            None => seq.serialize_element(&None::<f64>)?,
        }
    }
    seq.end()
}

struct Whole(f64);

impl Serialize for Whole {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        serialize_number(self.0, s)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartBlock {
    pub v: u64,
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub kind: ChartKind,
    pub x: ChartX,
    pub series: Vec<ChartSeries>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartKind {
    Bar,
    Line,
    Area,
    Pie,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartX {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(deserialize_with = "lenient_strings")]
    pub values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSeries {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// One value per x value; `null` is a gap.
    #[serde(serialize_with = "serialize_values")]
    pub values: Vec<Option<f64>>,
    #[serde(default)]
    pub cite: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FiguresBlock {
    pub v: u64,
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub items: Vec<Figure>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Figure {
    pub label: String,
    #[serde(deserialize_with = "lenient_string")]
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
    #[serde(default)]
    pub cite: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepsBlock {
    pub v: u64,
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub items: Vec<BlockStep>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockStep {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub cite: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StrOrNum {
    S(String),
    U(u64),
    I(i64),
    F(f64),
}

impl StrOrNum {
    fn into_string(self) -> String {
        match self {
            StrOrNum::S(s) => s,
            StrOrNum::U(n) => n.to_string(),
            StrOrNum::I(n) => n.to_string(),
            StrOrNum::F(n) => fmt_num(n),
        }
    }
}

/// A string, or a number written as one (models write `2024` for the x value "2024").
fn lenient_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(StrOrNum::deserialize(d)?.into_string())
}

fn lenient_strings<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Vec::<StrOrNum>::deserialize(d)?
        .into_iter()
        .map(StrOrNum::into_string)
        .collect())
}

impl Block {
    /// `table`, `chart`, `figures` or `steps`.
    pub fn type_name(&self) -> &'static str {
        match self {
            Block::Table(_) => "table",
            Block::Chart(_) => "chart",
            Block::Figures(_) => "figures",
            Block::Steps(_) => "steps",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Block::Table(b) => &b.id,
            Block::Chart(b) => &b.id,
            Block::Figures(b) => &b.id,
            Block::Steps(b) => &b.id,
        }
    }

    pub fn set_id(&mut self, id: String) {
        match self {
            Block::Table(b) => b.id = id,
            Block::Chart(b) => b.id = id,
            Block::Figures(b) => b.id = id,
            Block::Steps(b) => b.id = id,
        }
    }

    pub fn title(&self) -> Option<&str> {
        match self {
            Block::Table(b) => b.title.as_deref(),
            Block::Chart(b) => b.title.as_deref(),
            Block::Figures(b) => b.title.as_deref(),
            Block::Steps(b) => b.title.as_deref(),
        }
    }

    fn common_mut(
        &mut self,
    ) -> (
        &mut u64,
        &mut String,
        &mut Option<String>,
        &mut Option<String>,
    ) {
        match self {
            Block::Table(b) => (&mut b.v, &mut b.id, &mut b.title, &mut b.note),
            Block::Chart(b) => (&mut b.v, &mut b.id, &mut b.title, &mut b.note),
            Block::Figures(b) => (&mut b.v, &mut b.id, &mut b.title, &mut b.note),
            Block::Steps(b) => (&mut b.v, &mut b.id, &mut b.title, &mut b.note),
        }
    }

    fn note(&self) -> Option<&str> {
        match self {
            Block::Table(b) => b.note.as_deref(),
            Block::Chart(b) => b.note.as_deref(),
            Block::Figures(b) => b.note.as_deref(),
            Block::Steps(b) => b.note.as_deref(),
        }
    }

    /// Every `cite` list of the block, in reading order.
    pub fn for_each_cite(&mut self, f: &mut dyn FnMut(&mut Vec<usize>)) {
        match self {
            Block::Table(b) => b.rows.iter_mut().for_each(|r| f(&mut r.cite)),
            Block::Chart(b) => b.series.iter_mut().for_each(|s| f(&mut s.cite)),
            Block::Figures(b) => b.items.iter_mut().for_each(|i| f(&mut i.cite)),
            Block::Steps(b) => b.items.iter_mut().for_each(|i| f(&mut i.cite)),
        }
    }

    /// Every citation number the block names, in reading order, once each.
    pub fn cited(&self) -> Vec<usize> {
        let mut copy = self.clone();
        let mut out = Vec::new();
        copy.for_each_cite(&mut |c| {
            for n in c.iter() {
                if !out.contains(n) {
                    out.push(*n);
                }
            }
        });
        out
    }

    /// Every free-text string of the block (not keys).
    fn for_each_string(&mut self, f: &mut dyn FnMut(&mut String)) {
        let (_, _, title, note) = self.common_mut();
        for s in [title, note].into_iter().flatten() {
            f(s);
        }
        match self {
            Block::Table(b) => {
                for c in &mut b.columns {
                    f(&mut c.label);
                    if let Some(u) = &mut c.unit {
                        f(u);
                    }
                }
                for r in &mut b.rows {
                    for v in r.cells.values_mut() {
                        if let Some(CellValue::Text(s)) = v {
                            f(s);
                        }
                    }
                }
            }
            Block::Chart(b) => {
                if let Some(l) = &mut b.x.label {
                    f(l);
                }
                b.x.values.iter_mut().for_each(&mut *f);
                for s in &mut b.series {
                    f(&mut s.name);
                    if let Some(u) = &mut s.unit {
                        f(u);
                    }
                }
            }
            Block::Figures(b) => {
                for i in &mut b.items {
                    f(&mut i.label);
                    f(&mut i.value);
                    for s in [&mut i.unit, &mut i.change].into_iter().flatten() {
                        f(s);
                    }
                }
            }
            Block::Steps(b) => {
                for i in &mut b.items {
                    f(&mut i.title);
                    if let Some(d) = &mut i.detail {
                        f(d);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Validation.

/// Whether a text is not plain data: control characters (a string is one line), HTML tags,
/// links, URLs, a code fence or a Markdown link.
fn unsafe_reason(s: &str) -> Option<&'static str> {
    if s.chars().any(char::is_control) {
        return Some("a control character or line break");
    }
    let lower = s.to_lowercase();
    if lower.contains("```") {
        return Some("a code fence");
    }
    for needle in ["://", "www.", "javascript:", "data:", "mailto:", "]("] {
        if lower.contains(needle) {
            return Some("a URL or link");
        }
    }
    let chars: Vec<char> = lower.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c == '<'
            && chars
                .get(i + 1)
                .is_some_and(|n| n.is_ascii_alphabetic() || matches!(n, '/' | '!' | '?'))
        {
            return Some("HTML");
        }
    }
    None
}

struct Checker {
    limits: bool,
}

impl Checker {
    fn text(&self, what: &str, s: &str, max: usize, required: bool) -> Result<(), BlockError> {
        if let Some(why) = unsafe_reason(s) {
            return Err(BlockError::Unsafe(format!("{what} has {why}")));
        }
        if required && s.trim().is_empty() {
            return Err(BlockError::Shape(format!("{what} is empty")));
        }
        if self.limits && s.chars().count() > max {
            return Err(BlockError::Limit(format!(
                "{what} is over {max} characters"
            )));
        }
        Ok(())
    }

    fn opt(&self, what: &str, s: &Option<String>, max: usize) -> Result<(), BlockError> {
        match s {
            Some(s) => self.text(what, s, max, false),
            None => Ok(()),
        }
    }

    fn count(&self, what: &str, n: usize, min: usize, max: usize) -> Result<(), BlockError> {
        if n < min {
            return Err(BlockError::Shape(format!(
                "{what}: {n}, at least {min} needed"
            )));
        }
        if self.limits && n > max {
            return Err(BlockError::Limit(format!("{what}: {n}, at most {max}")));
        }
        Ok(())
    }

    fn cite(&self, what: &str, cite: &[usize]) -> Result<(), BlockError> {
        if self.limits && cite.len() > MAX_CITE {
            return Err(BlockError::Limit(format!(
                "{what}: more than {MAX_CITE} cite numbers"
            )));
        }
        if cite.contains(&0) {
            return Err(BlockError::Shape(format!(
                "{what}: cite numbers start at 1"
            )));
        }
        Ok(())
    }

    fn block(&self, block: &Block) -> Result<(), BlockError> {
        match block {
            Block::Table(b) => {
                self.head(b.v, &b.id, &b.title, &b.note)?;
                self.count("columns", b.columns.len(), 1, MAX_COLUMNS)?;
                self.count("rows", b.rows.len(), 1, MAX_ROWS)?;
                let mut keys = BTreeSet::new();
                for c in &b.columns {
                    if !valid_key(&c.key) {
                        return Err(BlockError::Shape(format!("column key `{}`", c.key)));
                    }
                    if !keys.insert(c.key.as_str()) {
                        return Err(BlockError::Shape(format!("column key `{}` twice", c.key)));
                    }
                    self.text("a column label", &c.label, MAX_LABEL, true)?;
                    self.opt("a column unit", &c.unit, MAX_UNIT)?;
                }
                for r in &b.rows {
                    for (k, v) in &r.cells {
                        if !keys.contains(k.as_str()) {
                            return Err(BlockError::Shape(format!(
                                "a cell for unknown column `{k}`"
                            )));
                        }
                        if let Some(CellValue::Text(s)) = v {
                            self.text("a cell", s, MAX_CELL, false)?;
                        }
                    }
                    self.cite("a row", &r.cite)?;
                }
            }
            Block::Chart(b) => {
                self.head(b.v, &b.id, &b.title, &b.note)?;
                self.opt("the x label", &b.x.label, MAX_LABEL)?;
                self.count("x values", b.x.values.len(), 1, MAX_X_VALUES)?;
                self.count("series", b.series.len(), 1, MAX_SERIES)?;
                if b.kind == ChartKind::Pie && b.series.len() != 1 {
                    return Err(BlockError::Shape("a pie has exactly one series".into()));
                }
                for x in &b.x.values {
                    self.text("an x value", x, MAX_LABEL, true)?;
                }
                for s in &b.series {
                    self.text("a series name", &s.name, MAX_LABEL, true)?;
                    self.opt("a series unit", &s.unit, MAX_UNIT)?;
                    if s.values.len() != b.x.values.len() {
                        return Err(BlockError::Shape(format!(
                            "series `{}` has {} values for {} x values",
                            s.name,
                            s.values.len(),
                            b.x.values.len()
                        )));
                    }
                    self.cite("a series", &s.cite)?;
                }
            }
            Block::Figures(b) => {
                self.head(b.v, &b.id, &b.title, &b.note)?;
                self.count("figures", b.items.len(), 1, MAX_FIGURES)?;
                for i in &b.items {
                    self.text("a figure label", &i.label, MAX_LABEL, true)?;
                    self.text("a figure value", &i.value, MAX_VALUE, true)?;
                    self.opt("a figure unit", &i.unit, MAX_UNIT)?;
                    self.opt("a figure change", &i.change, MAX_VALUE)?;
                    self.cite("a figure", &i.cite)?;
                }
            }
            Block::Steps(b) => {
                self.head(b.v, &b.id, &b.title, &b.note)?;
                self.count("steps", b.items.len(), MIN_STEPS, MAX_STEPS)?;
                for i in &b.items {
                    self.text("a step title", &i.title, MAX_TITLE, true)?;
                    self.opt("a step detail", &i.detail, MAX_DETAIL)?;
                    self.cite("a step", &i.cite)?;
                }
            }
        }
        Ok(())
    }

    fn head(
        &self,
        v: u64,
        id: &str,
        title: &Option<String>,
        note: &Option<String>,
    ) -> Result<(), BlockError> {
        if v != BLOCK_VERSION {
            return Err(BlockError::Version(v));
        }
        if id.len() > 16
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(BlockError::Shape("the id".into()));
        }
        self.opt("the title", title, MAX_TITLE)?;
        self.opt("the note", note, MAX_NOTE)
    }
}

fn valid_key(k: &str) -> bool {
    let mut chars = k.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && k.len() <= MAX_KEY
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Checks the shape and limits of a block: version, counts, lengths, keys, and that every
/// string is plain data. Does not look at citations (see [`check_citations`]).
pub fn validate(block: &Block) -> Result<(), BlockError> {
    Checker { limits: true }.block(block)
}

/// The same checks without counts and lengths: what a Markdown fallback needs to be safe.
fn validate_loose(block: &Block) -> Result<(), BlockError> {
    Checker { limits: false }.block(block)
}

// ---------------------------------------------------------------------------------------------
// Numbers.

/// Numbers in `text` as digit strings without `$`, `%` and thousands commas; citation marks and
/// list numbers (`1. `) are not numbers. (`99.95%` is `99.95`, `$2,100` is `2100`.)
pub fn numbers_in(text: &str) -> Vec<String> {
    let mut plain = String::new();
    for line in text.lines() {
        let t = line.trim_start();
        let digits = t.chars().take_while(char::is_ascii_digit).count();
        let line = if digits > 0
            && t[digits..].starts_with(['.', ')'])
            && t[digits + 1..].starts_with(' ')
        {
            &t[digits + 1..]
        } else {
            line
        };
        plain.push_str(line);
        plain.push('\n');
    }
    let mut out = Vec::new();
    let mut rest = plain.as_str();
    let mut stripped = String::new();
    while let Some(open) = rest.find('[') {
        stripped.push_str(&rest[..open]);
        let after = &rest[open..];
        match after.find(']') {
            Some(close)
                if after[1..close]
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == ',' || c == ' ' || c == 'A') =>
            {
                stripped.push(' ');
                rest = &after[close + 1..];
            }
            _ => {
                stripped.push('[');
                rest = &after[1..];
            }
        }
    }
    stripped.push_str(rest);
    let mut cur = String::new();
    let chars: Vec<char> = stripped.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        let continues = (*c == ',' || *c == '.')
            && !cur.is_empty()
            && chars.get(i + 1).is_some_and(char::is_ascii_digit);
        if c.is_ascii_digit() || continues {
            if *c != ',' {
                cur.push(*c);
            }
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn same_number(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

/// A number as plain text, with no exponent and no trailing `.0`.
fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// The figures a statement states, each also in another magnitude when the statement writes it
/// that way: `$4.1M` is 4.1 and 4,100,000; `$2,100` is also 2.1 (thousands). Only a different
/// way of writing the same figure, never arithmetic.
fn statement_numbers(text: &str) -> Vec<f64> {
    let mut out: Vec<f64> = parse_all(&[text.to_owned()]);
    for n in out.clone() {
        if n >= 1000.0 {
            out.extend([n / 1e3, n / 1e6, n / 1e9]);
        }
    }
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len()
            && (chars[i].is_ascii_digit()
                || (matches!(chars[i], ',' | '.')
                    && chars.get(i + 1).is_some_and(char::is_ascii_digit)))
        {
            i += 1;
        }
        let digits: String = chars[start..i].iter().filter(|c| **c != ',').collect();
        let mut j = i;
        while chars.get(j) == Some(&' ') {
            j += 1;
        }
        let word: String = chars[j..]
            .iter()
            .take_while(|c| c.is_alphabetic())
            .collect::<String>()
            .to_lowercase();
        let mult = match word.as_str() {
            "k" | "thousand" => 1e3,
            "m" | "mm" | "million" => 1e6,
            "b" | "bn" | "billion" => 1e9,
            _ => continue,
        };
        if let Ok(n) = digits.parse::<f64>() {
            out.push(n * mult);
        }
    }
    out
}

/// One thing that cites: a row, a series, a figure or a step, with the numbers it states.
struct Unit {
    what: String,
    cite: Vec<usize>,
    numbers: Vec<f64>,
    needs_cite: bool,
}

fn parse_all(texts: &[String]) -> Vec<f64> {
    texts
        .iter()
        .flat_map(|t| numbers_in(t))
        .filter_map(|n| n.parse::<f64>().ok())
        .collect()
}

fn units(block: &Block) -> Vec<Unit> {
    let mut out = Vec::new();
    match block {
        Block::Table(b) => {
            for (i, r) in b.rows.iter().enumerate() {
                let mut texts = Vec::new();
                let mut numbers = Vec::new();
                for c in &b.columns {
                    if c.kind == ColumnKind::Date {
                        continue;
                    }
                    match r.cells.get(&c.key) {
                        Some(Some(CellValue::Number(n))) => numbers.push(n.abs()),
                        Some(Some(CellValue::Text(s))) => texts.push(s.clone()),
                        _ => {}
                    }
                }
                numbers.extend(parse_all(&texts));
                out.push(Unit {
                    what: format!("row {}", i + 1),
                    cite: r.cite.clone(),
                    needs_cite: !numbers.is_empty(),
                    numbers,
                });
            }
        }
        Block::Chart(b) => {
            for s in &b.series {
                out.push(Unit {
                    what: format!("series `{}`", s.name),
                    cite: s.cite.clone(),
                    numbers: s.values.iter().flatten().map(|n| n.abs()).collect(),
                    needs_cite: true,
                });
            }
        }
        Block::Figures(b) => {
            for i in &b.items {
                let mut texts = vec![i.value.clone()];
                texts.extend(i.change.clone());
                out.push(Unit {
                    what: format!("figure `{}`", i.label),
                    cite: i.cite.clone(),
                    numbers: parse_all(&texts),
                    needs_cite: true,
                });
            }
        }
        Block::Steps(b) => {
            for (n, i) in b.items.iter().enumerate() {
                let mut texts = vec![i.title.clone()];
                texts.extend(i.detail.clone());
                let numbers = parse_all(&texts);
                out.push(Unit {
                    what: format!("step {}", n + 1),
                    cite: i.cite.clone(),
                    needs_cite: !numbers.is_empty(),
                    numbers,
                });
            }
        }
    }
    out
}

/// Checks a block against the answer's citations. `statements` maps each citation number the
/// composer used to its statement. Every row, series, figure or step that states a number must
/// cite (when any citation exists), every cited number must be a citation, and every number
/// the unit states must occur in the statements it cites: a block never computes a figure.
pub fn check_citations(
    block: &Block,
    statements: &BTreeMap<usize, String>,
) -> Result<(), BlockError> {
    let have_sources = !statements.is_empty();
    for u in units(block) {
        if let Some(n) = u.cite.iter().find(|n| !statements.contains_key(n)) {
            return Err(BlockError::Cite(format!(
                "{} cites {n}, which is not a citation of this answer",
                u.what
            )));
        }
        if u.cite.is_empty() {
            if have_sources && u.needs_cite {
                return Err(BlockError::Cite(format!("{} has no cite", u.what)));
            }
            continue;
        }
        let allowed: Vec<f64> = u
            .cite
            .iter()
            .filter_map(|n| statements.get(n))
            .flat_map(|st| statement_numbers(st))
            .collect();
        if let Some(n) = u
            .numbers
            .iter()
            .find(|n| !allowed.iter().any(|a| same_number(**n, *a)))
        {
            return Err(BlockError::Number(format!(
                "{} states {}",
                u.what,
                fmt_num(*n)
            )));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Fences.

/// A piece of an answer's text, exactly as written.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Raw {
    Markdown(String),
    /// A `ko:<kind>` fence.
    Fence {
        kind: String,
        body: String,
        closed: bool,
        raw: String,
    },
}

/// The opening of a fence: `(backticks, info)`.
fn fence_open(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_end_matches(['\n', '\r']);
    let indent = t.len() - t.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let t = &t[indent..];
    let ticks = t.chars().take_while(|c| *c == '`').count();
    if ticks < 3 {
        return None;
    }
    let info = t[ticks..].trim();
    if info.contains('`') {
        return None;
    }
    Some((ticks, info))
}

fn fence_close(line: &str, ticks: usize) -> bool {
    let t = line.trim();
    t.len() >= ticks && t.chars().all(|c| c == '`')
}

/// Splits `text` into Markdown and `ko:` fences. Other code fences are left whole, so a `ko:`
/// fence quoted inside one is not a block. Concatenating the pieces gives `text` back.
pub(crate) fn split_fences(text: &str) -> Vec<Raw> {
    let mut out = Vec::new();
    let mut md = String::new();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let Some((ticks, info)) = fence_open(line) else {
            md.push_str(line);
            i += 1;
            continue;
        };
        let start = i;
        i += 1;
        let mut closed = false;
        while i < lines.len() {
            let done = fence_close(lines[i], ticks);
            i += 1;
            if done {
                closed = true;
                break;
            }
        }
        let end = i;
        if let Some(kind) = info.strip_prefix("ko:") {
            if !md.is_empty() {
                out.push(Raw::Markdown(std::mem::take(&mut md)));
            }
            let body_end = if closed { end - 1 } else { end };
            out.push(Raw::Fence {
                kind: kind.trim().to_owned(),
                body: lines[start + 1..body_end].concat(),
                closed,
                raw: lines[start..end].concat(),
            });
        } else {
            lines[start..end].iter().for_each(|l| md.push_str(l));
        }
    }
    if !md.is_empty() {
        out.push(Raw::Markdown(md));
    }
    out
}

/// What a fence turned out to be.
pub(crate) struct Loaded {
    pub error: BlockError,
    /// The block when the body was understood but failed validation.
    pub block: Option<Box<Block>>,
}

/// Parses and validates one fence. Marks like `[1]` inside text are dropped first (the `cite`
/// lists carry the citations), the id is left as written.
pub(crate) fn load(kind: &str, body: &str, closed: bool) -> Result<Block, Loaded> {
    let bare = |error| Loaded { error, block: None };
    if !closed {
        return Err(bare(BlockError::Unclosed));
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(bare(BlockError::TooLarge(body.len())));
    }
    if !matches!(kind, "table" | "chart" | "figures" | "steps") {
        return Err(bare(BlockError::UnknownType(kind.to_owned())));
    }
    let mut value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| bare(BlockError::Json(e.to_string())))?;
    let Some(object) = value.as_object_mut() else {
        return Err(bare(BlockError::Json("the body is not an object".into())));
    };
    match object.get("type").and_then(|t| t.as_str()) {
        None => {
            object.insert("type".into(), kind.into());
        }
        Some(t) if t == kind => {}
        Some(t) => {
            return Err(bare(BlockError::TypeMismatch {
                fence: kind.to_owned(),
                body: t.chars().take(24).collect(),
            }));
        }
    }
    let mut block: Block =
        serde_json::from_value(value).map_err(|e| bare(BlockError::Json(e.to_string())))?;
    block.for_each_string(&mut |s| {
        if s.contains('[') {
            *s = crate::compose::strip_markers(s);
        }
    });
    match validate(&block) {
        Ok(()) => Ok(block),
        Err(error) => Err(Loaded {
            error,
            block: Some(Box::new(block)),
        }),
    }
}

/// A piece of an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Segment {
    Markdown(String),
    Block(Block),
    /// A `ko:` fence that is not a valid block. `block` is the parsed block when the body was
    /// understood and only failed validation.
    Rejected {
        raw: String,
        error: BlockError,
        block: Option<Block>,
    },
}

/// Splits an answer into Markdown and valid blocks; a `ko:` fence that is not a valid block is
/// a [`Segment::Rejected`]. Text outside the fences is returned as written.
pub fn parse_blocks(text: &str) -> Vec<Segment> {
    split_fences(text)
        .into_iter()
        .map(|r| match r {
            Raw::Markdown(s) => Segment::Markdown(s),
            Raw::Fence {
                kind,
                body,
                closed,
                raw,
            } => match load(&kind, &body, closed) {
                Ok(b) => Segment::Block(b),
                Err(l) => Segment::Rejected {
                    raw,
                    error: l.error,
                    block: l.block.map(|b| *b),
                },
            },
        })
        .collect()
}

/// The fence for a block, as it is written into an answer: one JSON object on one line.
pub fn render_block(block: &Block) -> String {
    let json = serde_json::to_string(block).unwrap_or_default();
    format!("```ko:{}\n{json}\n```", block.type_name())
}

// ---------------------------------------------------------------------------------------------
// Fallback.

/// A string made safe for one line of Markdown: single line, no emphasis or code marks, and no
/// stray citation marks.
fn clean(s: &str) -> String {
    let s = crate::compose::strip_markers(s);
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(['*', '`'], "")
}

fn cell_text(s: &str) -> String {
    clean(s).replace('|', "\\|")
}

fn marks(cite: &[usize]) -> String {
    if cite.is_empty() {
        return String::new();
    }
    let n: Vec<String> = cite.iter().map(usize::to_string).collect();
    format!(" [{}]", n.join(", "))
}

fn money(n: f64, unit: Option<&str>) -> String {
    match unit.map(str::trim) {
        Some("USD" | "$") => format!("${}", fmt_num(n)),
        Some("EUR" | "€") => format!("€{}", fmt_num(n)),
        Some("GBP" | "£") => format!("£{}", fmt_num(n)),
        Some(u) if !u.is_empty() => format!("{} {}", fmt_num(n), clean(u)),
        _ => fmt_num(n),
    }
}

fn fmt_cell(col: &TableColumn, v: &Option<CellValue>) -> String {
    match v {
        None => "-".to_owned(),
        Some(CellValue::Text(s)) => cell_text(s),
        Some(CellValue::Number(n)) => match col.kind {
            ColumnKind::Money => money(*n, col.unit.as_deref()),
            ColumnKind::Percent => format!("{}%", fmt_num(*n)),
            _ => fmt_num(*n),
        },
    }
}

fn header_cell(label: &str, unit: Option<&str>) -> String {
    match unit.map(clean).filter(|u| !u.is_empty()) {
        Some(u) => format!("{} ({u})", cell_text(label)),
        None => cell_text(label),
    }
}

fn md_table(header: &[String], rows: &[Vec<String>]) -> String {
    let mut out = format!(
        "| {} |\n|{}\n",
        header.join(" | "),
        "---|".repeat(header.len())
    );
    for r in rows {
        out.push_str(&format!("| {} |\n", r.join(" | ")));
    }
    out.trim_end().to_owned()
}

/// The same content as plain Markdown: a table or a list, with the `[n]` marks of the cites.
/// Empty when the block has nothing to show. The input should have passed [`validate`] (the
/// server also accepts blocks that only break a count or length limit); the output is made safe
/// regardless.
pub fn render_fallback(block: &Block) -> String {
    let body = match block {
        Block::Table(b) => {
            if b.columns.is_empty() || b.rows.is_empty() {
                return String::new();
            }
            let header: Vec<String> = b
                .columns
                .iter()
                .map(|c| {
                    let unit = (c.kind == ColumnKind::Number).then_some(c.unit.as_deref());
                    header_cell(&c.label, unit.flatten())
                })
                .collect();
            let rows: Vec<Vec<String>> = b
                .rows
                .iter()
                .map(|r| {
                    let mut cells: Vec<String> = b
                        .columns
                        .iter()
                        .map(|c| fmt_cell(c, r.cells.get(&c.key).unwrap_or(&None)))
                        .collect();
                    if let Some(last) = cells.last_mut() {
                        last.push_str(&marks(&r.cite));
                    }
                    cells
                })
                .collect();
            md_table(&header, &rows)
        }
        Block::Chart(b) => {
            if b.series.is_empty() || b.x.values.is_empty() {
                return String::new();
            }
            let mut header = vec![cell_text(b.x.label.as_deref().unwrap_or(""))];
            header.extend(b.series.iter().map(|s| {
                format!(
                    "{}{}",
                    header_cell(&s.name, s.unit.as_deref()),
                    marks(&s.cite)
                )
            }));
            let rows: Vec<Vec<String>> =
                b.x.values
                    .iter()
                    .enumerate()
                    .map(|(i, x)| {
                        let mut row = vec![cell_text(x)];
                        row.extend(b.series.iter().map(|s| {
                            s.values
                                .get(i)
                                .copied()
                                .flatten()
                                .map_or_else(|| "-".to_owned(), fmt_num)
                        }));
                        row
                    })
                    .collect();
            md_table(&header, &rows)
        }
        Block::Figures(b) => b
            .items
            .iter()
            .map(|i| {
                let mut value = clean(&i.value);
                if let Some(u) = i.unit.as_deref().map(clean).filter(|u| !u.is_empty())
                    && !value.contains(&u)
                {
                    value = format!("{value} {u}");
                }
                if let Some(c) = i.change.as_deref().map(clean).filter(|c| !c.is_empty()) {
                    value = format!("{value} ({c})");
                }
                format!("- **{}**: {value}{}", clean(&i.label), marks(&i.cite))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Block::Steps(b) => b
            .items
            .iter()
            .enumerate()
            .map(|(n, i)| {
                let detail = i
                    .detail
                    .as_deref()
                    .map(clean)
                    .filter(|d| !d.is_empty())
                    .map_or_else(String::new, |d| format!(": {d}"));
                format!(
                    "{}. **{}**{detail}{}",
                    n + 1,
                    clean(&i.title),
                    marks(&i.cite)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
    };
    if body.is_empty() {
        return body;
    }
    match block.note().map(clean).filter(|n| !n.is_empty()) {
        Some(note) => format!("{body}\n\n{note}"),
        None => body,
    }
}

// ---------------------------------------------------------------------------------------------
// The server's pass over a composed answer.

/// What became of one `ko:` fence.
#[derive(Debug, Clone, PartialEq)]
pub enum BlockOutcome {
    /// Valid; kept as a block with this id.
    Kept { id: String },
    /// Replaced by Markdown, for this reason.
    Fallback(String),
    /// Dropped, for this reason.
    Removed(String),
}

/// A fence of the composed answer and what became of it.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockNote {
    /// The type the fence named (`table`, ...), as written.
    pub kind: String,
    /// Whether it was a valid block as the model wrote it (before the citation check and the
    /// two-block limit).
    pub valid_as_written: bool,
    pub outcome: BlockOutcome,
}

/// The answer after the server's pass.
#[derive(Debug, Clone, PartialEq)]
pub struct Sanitized {
    pub text: String,
    pub notes: Vec<BlockNote>,
}

fn join_parts(parts: Vec<String>, trailing_newline: bool) -> String {
    let parts: Vec<&str> = parts
        .iter()
        .map(|p| p.trim_matches(['\n', '\r']))
        .filter(|p| !p.trim().is_empty())
        .collect();
    let mut text = parts.join("\n\n");
    if trailing_newline && !text.is_empty() {
        text.push('\n');
    }
    text
}

/// The server's pass over a composed answer, before renumbering. `statements` maps each citation
/// number the composer used (as the composer numbered it) to its statement. Every `ko:` fence
/// is parsed and validated:
///
/// - valid, cited and the figures in its cited statements: kept, with the id `b1`, `b2`, ...
///   assigned here (whatever the model wrote), written back as one canonical line of JSON;
/// - valid but a third block, or `allow` is false (a surface that cannot draw blocks): its
///   Markdown fallback;
/// - parsed but over a count or length limit: the fallback, when everything else holds;
/// - anything else (not JSON, wrong types, HTML or URLs, inconsistent, an uncited number, a
///   number the cited statements do not have, a citation that does not exist): removed. A
///   fallback would carry the same figures and marks, so it is never made for those.
///
/// Text without a `ko:` fence is returned unchanged.
pub fn sanitize_blocks(text: &str, statements: &BTreeMap<usize, String>, allow: bool) -> Sanitized {
    let raws = split_fences(text);
    if !raws.iter().any(|r| matches!(r, Raw::Fence { .. })) {
        return Sanitized {
            text: text.to_owned(),
            notes: Vec::new(),
        };
    }
    let mut parts = Vec::new();
    let mut notes = Vec::new();
    let mut kept = 0usize;
    for raw in raws {
        let Raw::Fence {
            kind, body, closed, ..
        } = raw
        else {
            if let Raw::Markdown(s) = raw {
                parts.push(s);
            }
            continue;
        };
        let loaded = load(&kind, &body, closed);
        let valid_as_written = loaded.is_ok();
        let outcome = match loaded {
            Ok(mut block) => match check_citations(&block, statements) {
                Err(e) => BlockOutcome::Removed(e.to_string()),
                Ok(()) if !allow => fallback_part(&block, "blocks are off", &mut parts),
                Ok(()) if kept >= MAX_BLOCKS => {
                    fallback_part(&block, "more than two blocks", &mut parts)
                }
                Ok(()) => {
                    kept += 1;
                    let id = format!("b{kept}");
                    block.set_id(id.clone());
                    parts.push(render_block(&block));
                    BlockOutcome::Kept { id }
                }
            },
            Err(Loaded {
                error,
                block: Some(block),
            }) if validate_loose(&block).is_ok() && check_citations(&block, statements).is_ok() => {
                fallback_part(&block, &error.to_string(), &mut parts)
            }
            Err(Loaded { error, .. }) => BlockOutcome::Removed(error.to_string()),
        };
        notes.push(BlockNote {
            kind,
            valid_as_written,
            outcome,
        });
    }
    Sanitized {
        text: join_parts(parts, text.ends_with('\n')),
        notes,
    }
}

fn fallback_part(block: &Block, why: &str, parts: &mut Vec<String>) -> BlockOutcome {
    let md = render_fallback(block);
    if md.is_empty() {
        return BlockOutcome::Removed(format!("{why}; nothing to show"));
    }
    parts.push(md);
    BlockOutcome::Fallback(why.to_owned())
}

/// `text` with every block replaced by its Markdown fallback and every invalid fence dropped:
/// for a prompt that carries an earlier answer as context, where JSON would be noise.
pub(crate) fn for_context(text: &str) -> String {
    without_blocks(text)
}

/// `text` as plain Markdown: every block replaced by its Markdown fallback and every invalid
/// fence dropped. For a surface that cannot draw blocks (Slack, MCP, exports).
pub fn without_blocks(text: &str) -> String {
    let raws = split_fences(text);
    if !raws.iter().any(|r| matches!(r, Raw::Fence { .. })) {
        return text.to_owned();
    }
    let parts = raws
        .into_iter()
        .map(|r| match r {
            Raw::Markdown(s) => s,
            Raw::Fence {
                kind, body, closed, ..
            } => match load(&kind, &body, closed) {
                Ok(b) => render_fallback(&b),
                Err(_) => String::new(),
            },
        })
        .collect();
    join_parts(parts, text.ends_with('\n'))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn fence(kind: &str, body: serde_json::Value) -> String {
        format!("```ko:{kind}\n{body}\n```")
    }

    fn statements() -> BTreeMap<usize, String> {
        BTreeMap::from([
            (2, "Acme costs about $900 a month".to_owned()),
            (5, "Beta costs about $700 a month".to_owned()),
            (7, "Net 30 with a 3% rebate".to_owned()),
        ])
    }

    fn table_body() -> serde_json::Value {
        json!({"v":1,"type":"table","columns":[
            {"key":"name","label":"Rival","kind":"text"},
            {"key":"price","label":"Price","kind":"money","unit":"USD"}],
          "rows":[{"cells":{"name":"Acme","price":900},"cite":[2]},
                  {"cells":{"name":"Beta","price":700},"cite":[5]}]})
    }

    #[test]
    fn numbers_are_read_without_marks_commas_or_list_numbers() {
        assert_eq!(
            numbers_in("About $2,100 a month [1, 2]. 35% off [3]."),
            ["2100", "35"]
        );
        assert_eq!(
            numbers_in("1. Do this\n2. Then 99.95% uptime [4]"),
            ["99.95"]
        );
    }

    #[test]
    fn a_valid_table_is_kept_with_a_server_id() {
        let text = format!("Two rivals.\n\n{}\n", fence("table", table_body()));
        let s = sanitize_blocks(&text, &statements(), true);
        assert_eq!(s.notes.len(), 1);
        assert_eq!(s.notes[0].outcome, BlockOutcome::Kept { id: "b1".into() });
        let segs = parse_blocks(&s.text);
        assert!(
            matches!(&segs[..], [Segment::Markdown(_), Segment::Block(Block::Table(t))] if t.id == "b1"),
            "{segs:?}"
        );
    }

    #[test]
    fn the_model_cannot_choose_ids() {
        let mut a = table_body();
        a["id"] = json!("evil id with spaces");
        let mut b = table_body();
        b["id"] = json!("b1");
        let text = format!("A.\n\n{}\n\n{}\n", fence("table", a), fence("table", b));
        let s = sanitize_blocks(&text, &statements(), true);
        // The first one was not valid with that id, but it only fails a shape rule: removed.
        assert!(
            matches!(s.notes[0].outcome, BlockOutcome::Removed(_)),
            "{s:?}"
        );
        assert_eq!(s.notes[1].outcome, BlockOutcome::Kept { id: "b1".into() });
    }

    #[test]
    fn text_without_fences_is_untouched() {
        let t = "Net 30 [1].\n\n```json\n{\"a\":1}\n```\n";
        let s = sanitize_blocks(t, &statements(), true);
        assert_eq!(s.text, t);
        assert!(s.notes.is_empty());
    }

    #[test]
    fn a_ko_fence_quoted_inside_another_fence_is_not_a_block() {
        let t = "Example:\n\n```text\n```ko:table\n{}\n```\n";
        assert!(
            split_fences(t)
                .iter()
                .all(|r| matches!(r, Raw::Markdown(_)))
        );
    }

    #[test]
    fn the_fallback_of_each_type_says_the_same() {
        let table = parse_blocks(&fence("table", table_body()));
        let Segment::Block(t) = &table[0] else {
            panic!("{table:?}")
        };
        assert_eq!(
            render_fallback(t),
            "| Rival | Price |\n|---|---|\n| Acme | $900 [2] |\n| Beta | $700 [5] |"
        );
        let chart = json!({"v":1,"type":"chart","kind":"bar","x":{"label":"Quarter","values":["Q1","Q2"]},
            "series":[{"name":"Revenue","unit":"USD","values":[900,null],"cite":[2]}]});
        let Segment::Block(c) = &parse_blocks(&fence("chart", chart))[0] else {
            panic!()
        };
        assert_eq!(
            render_fallback(c),
            "| Quarter | Revenue (USD) [2] |\n|---|---|\n| Q1 | 900 |\n| Q2 | - |"
        );
        let figures = json!({"v":1,"type":"figures","items":[
            {"label":"Payment terms","value":"Net 30","change":"3% rebate","cite":[7]}]});
        let Segment::Block(f) = &parse_blocks(&fence("figures", figures))[0] else {
            panic!()
        };
        assert_eq!(
            render_fallback(f),
            "- **Payment terms**: Net 30 (3% rebate) [7]"
        );
        let steps = json!({"v":1,"type":"steps","items":[
            {"title":"Send the form","detail":"Within 30 days","cite":[7]},{"title":"Wait"}]});
        let Segment::Block(s) = &parse_blocks(&fence("steps", steps))[0] else {
            panic!()
        };
        assert_eq!(
            render_fallback(s),
            "1. **Send the form**: Within 30 days [7]\n2. **Wait**"
        );
    }

    #[test]
    fn a_block_over_a_count_limit_falls_back_when_the_rest_holds() {
        let columns: Vec<_> = (0..9)
            .map(|i| json!({"key": format!("c{i}"), "label": format!("C{i}"), "kind": "text"}))
            .collect();
        let body = json!({"v":1,"type":"table","columns":columns,
            "rows":[{"cells":{"c0":"a","c8":"z"},"cite":[]}]});
        let s = sanitize_blocks(
            &format!("A.\n\n{}", fence("table", body)),
            &statements(),
            true,
        );
        assert!(
            matches!(s.notes[0].outcome, BlockOutcome::Fallback(_)),
            "{s:?}"
        );
        assert!(!s.notes[0].valid_as_written);
        assert!(s.text.contains("| C0 |"), "{}", s.text);
        assert!(!s.text.contains("ko:"));
    }

    #[test]
    fn uncited_and_unsupported_numbers_remove_the_block() {
        let st = statements();
        let mut no_cite = table_body();
        no_cite["rows"][0]["cite"] = json!([]);
        let mut wrong = table_body();
        wrong["rows"][0]["cells"]["price"] = json!(950);
        let mut unknown = table_body();
        unknown["rows"][0]["cite"] = json!([9]);
        let mut crossed = table_body();
        crossed["rows"][0]["cite"] = json!([5]);
        for (name, body) in [
            ("no cite", no_cite),
            ("wrong number", wrong),
            ("unknown citation", unknown),
            ("cites the other statement", crossed),
        ] {
            let s = sanitize_blocks(&format!("A.\n\n{}\n", fence("table", body)), &st, true);
            assert!(
                matches!(s.notes[0].outcome, BlockOutcome::Removed(_)),
                "{name}: {s:?}"
            );
            assert_eq!(s.text, "A.\n", "{name}");
        }
    }

    #[test]
    fn computed_chart_values_are_refused() {
        let body = json!({"v":1,"type":"chart","kind":"bar","x":{"values":["Acme","Beta"]},
            "series":[{"name":"Price","values":[900,1600],"cite":[2,5]}]});
        let s = sanitize_blocks(&fence("chart", body), &statements(), true);
        assert!(matches!(s.notes[0].outcome, BlockOutcome::Removed(_)));
        assert_eq!(s.text, "");
    }

    #[test]
    fn hostile_bodies_never_survive() {
        let st = statements();
        let huge = format!(
            "{{\"v\":1,\"type\":\"table\",\"columns\":[],\"rows\":[],\"note\":\"{}\"}}",
            "x".repeat(MAX_BODY_BYTES)
        );
        let mut deep = "[".repeat(5000);
        deep.push_str(&"]".repeat(5000));
        let rows: Vec<_> = (0..51)
            .map(|_| json!({"cells":{"a":"x"},"cite":[]}))
            .collect();
        let mut bodies: Vec<(&str, String)> = vec![
            ("huge", huge),
            ("deeply nested", deep),
            ("not json", "{oops".into()),
            ("array", "[1,2]".into()),
            ("wrong types", r#"{"v":"1","columns":3,"rows":"x"}"#.into()),
            (
                "script in a cell",
                table_with_cell("<script>alert(1)</script>").to_string(),
            ),
            (
                "img tag",
                table_with_cell("<img src=x onerror=alert(1)>").to_string(),
            ),
            (
                "url",
                table_with_cell("see https://evil.example/x").to_string(),
            ),
            ("javascript", table_with_cell("javascript:alert(1)").to_string()),
            ("markdown link", table_with_cell("[x](http://e)").to_string()),
            ("newline", table_with_cell("a\nb").to_string()),
            ("code fence", table_with_cell("```").to_string()),
            ("too long", table_with_cell(&"y".repeat(500)).to_string()),
            ("version", json!({"v":2,"type":"steps","items":[]}).to_string()),
            ("too many rows", json!({"v":1,"type":"table","columns":[{"key":"a","label":"A","kind":"text"}],"rows":rows}).to_string()),
            ("number as cell object", r#"{"v":1,"type":"table","columns":[{"key":"a","label":"A","kind":"text"}],"rows":[{"cells":{"a":{"x":1}},"cite":[]}]}"#.into()),
            ("negative cite", r#"{"v":1,"type":"steps","items":[{"title":"a","cite":[-1]},{"title":"b"}]}"#.into()),
        ];
        bodies.push((
            "unknown column",
            table_with_cell("a")
                .to_string()
                .replace("\"name\":\"a\"", "\"zzz\":\"a\""),
        ));
        for (name, body) in bodies {
            let text = format!("A.\n\n```ko:table\n{body}\n```\n");
            let s = sanitize_blocks(&text, &st, true);
            assert!(
                !s.text.contains("ko:") && !s.text.contains("<") && !s.text.contains("://"),
                "{name}: {}",
                s.text
            );
            assert!(
                s.notes
                    .iter()
                    .all(|n| !matches!(n.outcome, BlockOutcome::Kept { .. })),
                "{name}: {s:?}"
            );
        }
    }

    fn table_with_cell(cell: &str) -> serde_json::Value {
        json!({"v":1,"type":"table","columns":[{"key":"name","label":"Rival","kind":"text"}],
            "rows":[{"cells":{"name":cell},"cite":[]},{"cells":{"name":"b"},"cite":[]}]})
    }

    #[test]
    fn unknown_types_unclosed_and_mismatched_fences_are_removed() {
        let st = statements();
        for text in [
            "A.\n\n```ko:video\n{}\n```\n".to_owned(),
            format!("A.\n\n```ko:table\n{}\n", table_body()),
            format!("A.\n\n```ko:chart\n{}\n```\n", table_body()),
        ] {
            let s = sanitize_blocks(&text, &st, true);
            assert_eq!(s.text, "A.\n", "{text}");
        }
    }

    #[test]
    fn at_most_two_blocks_and_the_rest_fall_back() {
        let one = fence("table", table_body());
        let text = format!("A.\n\n{one}\n\n{one}\n\n{one}\n");
        let s = sanitize_blocks(&text, &statements(), true);
        let ids: Vec<_> = s
            .notes
            .iter()
            .map(|n| match &n.outcome {
                BlockOutcome::Kept { id } => id.clone(),
                BlockOutcome::Fallback(w) => format!("fallback: {w}"),
                BlockOutcome::Removed(w) => format!("removed: {w}"),
            })
            .collect();
        assert_eq!(ids, ["b1", "b2", "fallback: more than two blocks"]);
        assert_eq!(s.text.matches("```ko:table").count(), 2);
        assert!(s.text.contains("| Acme | $900 [2] |"));
    }

    #[test]
    fn with_blocks_off_every_valid_block_becomes_markdown() {
        let text = format!("A.\n\n{}\n\nB.\n", fence("table", table_body()));
        let s = sanitize_blocks(&text, &statements(), false);
        assert!(!s.text.contains("ko:"), "{}", s.text);
        assert!(s.text.starts_with("A.\n\n| Rival | Price |"), "{}", s.text);
        assert!(s.text.ends_with("\n\nB.\n"), "{}", s.text);
        assert!(matches!(s.notes[0].outcome, BlockOutcome::Fallback(_)));
    }

    #[test]
    fn a_hostile_string_is_made_safe_in_a_fallback_too() {
        let body = json!({"v":1,"type":"figures","items":[
            {"label":"**x** `y` | z","value":"Net 30","cite":[7]}]});
        let Segment::Block(f) = &parse_blocks(&fence("figures", body))[0] else {
            panic!()
        };
        assert_eq!(render_fallback(f), "- **x y | z**: Net 30 [7]");
    }

    #[test]
    fn marks_inside_text_are_dropped_and_numbers_still_checked() {
        let mut b = table_body();
        b["rows"][0]["cells"]["name"] = json!("Acme [2]");
        let s = sanitize_blocks(&fence("table", b), &statements(), true);
        assert!(
            matches!(s.notes[0].outcome, BlockOutcome::Kept { .. }),
            "{s:?}"
        );
        assert!(s.text.contains("\"Acme\""), "{}", s.text);
    }

    #[test]
    fn numeric_x_values_and_figure_values_are_accepted_as_text() {
        let body = json!({"v":1,"type":"chart","kind":"line","x":{"values":[2024, 2025]},
            "series":[{"name":"Price","values":[900,700],"cite":[2,5]}]});
        let s = sanitize_blocks(&fence("chart", body), &statements(), true);
        assert!(
            s.text.contains("\"values\":[\"2024\",\"2025\"]"),
            "{}",
            s.text
        );
        let body = json!({"v":1,"type":"figures","items":[{"label":"Term","value":30,"cite":[7]}]});
        let s = sanitize_blocks(&fence("figures", body), &statements(), true);
        assert!(
            matches!(s.notes[0].outcome, BlockOutcome::Kept { .. }),
            "{s:?}"
        );
    }

    #[test]
    fn dates_are_not_checked_and_files_only_answers_need_no_cite() {
        let body = json!({"v":1,"type":"table","columns":[
            {"key":"when","label":"When","kind":"date"},
            {"key":"what","label":"What","kind":"text"}],
          "rows":[{"cells":{"when":"2025-03-01","what":"Renewal"},"cite":[7]}]});
        let s = sanitize_blocks(&fence("table", body), &statements(), true);
        assert!(
            matches!(s.notes[0].outcome, BlockOutcome::Kept { .. }),
            "{s:?}"
        );
        let s = sanitize_blocks(&fence("table", table_body()), &BTreeMap::new(), true);
        assert!(
            matches!(s.notes[0].outcome, BlockOutcome::Removed(_)),
            "a cite names a citation that does not exist: {s:?}"
        );
        let mut b = table_body();
        b["rows"][0]["cite"] = json!([]);
        b["rows"][1]["cite"] = json!([]);
        let s = sanitize_blocks(&fence("table", b), &BTreeMap::new(), true);
        assert!(
            matches!(s.notes[0].outcome, BlockOutcome::Kept { .. }),
            "{s:?}"
        );
    }

    #[test]
    fn a_figure_written_in_another_magnitude_is_the_same_figure_but_arithmetic_is_not() {
        let st = BTreeMap::from([
            (1, "Revenue in Q1 was $4.1M".to_owned()),
            (2, "Revenue in Q2 was $4.6M".to_owned()),
        ]);
        let chart = |values: serde_json::Value| {
            json!({"v":1,"type":"chart","kind":"bar","x":{"values":["Q1","Q2"]},
                "series":[{"name":"Revenue","values":values,"cite":[1,2]}]})
        };
        let ok = sanitize_blocks(&fence("chart", chart(json!([4100000, 4600000]))), &st, true);
        assert!(
            matches!(ok.notes[0].outcome, BlockOutcome::Kept { .. }),
            "{ok:?}"
        );
        let ok = sanitize_blocks(&fence("chart", chart(json!([4.1, 4.6]))), &st, true);
        assert!(
            matches!(ok.notes[0].outcome, BlockOutcome::Kept { .. }),
            "{ok:?}"
        );
        // The sum of the two is not stated anywhere.
        let bad = sanitize_blocks(&fence("chart", chart(json!([4.1, 8.7]))), &st, true);
        assert!(
            matches!(bad.notes[0].outcome, BlockOutcome::Removed(_)),
            "{bad:?}"
        );
    }

    #[test]
    fn whole_numbers_are_written_as_whole_numbers() {
        let s = sanitize_blocks(&fence("table", table_body()), &statements(), true);
        assert!(
            s.text.contains("\"price\":900}") && !s.text.contains("900.0"),
            "{}",
            s.text
        );
        let chart = json!({"v":1,"type":"chart","kind":"bar","x":{"values":["A","B"]},
            "series":[{"name":"P","values":[900,null],"cite":[2]}]});
        let s = sanitize_blocks(&fence("chart", chart), &statements(), true);
        assert!(s.text.contains("\"values\":[900,null]"), "{}", s.text);
    }

    #[test]
    fn for_context_turns_blocks_into_markdown() {
        let text = format!("Two rivals.\n\n{}\n", fence("table", table_body()));
        let out = for_context(&text);
        assert!(
            out.contains("| Acme | $900 [2] |") && !out.contains("ko:"),
            "{out}"
        );
        assert_eq!(for_context("plain"), "plain");
    }
}
