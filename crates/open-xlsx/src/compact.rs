//! The default (compact) output of every command.
//!
//! An agent re-reads every tool output on each later turn, so the default
//! output is the smallest JSON that still lets it take the next step; `--full`
//! prints the engine's complete report instead. Everything here is a pure
//! function from the full JSON to the compact JSON, so nothing can be shown
//! that the full report does not contain.
//!
//! What must survive compaction (tests/compact.rs holds these):
//! - every `repaired` and `side_effect` change, as one short line each;
//! - every warning (shortened, never dropped, except the two bookkeeping lines
//!   named in [`warnings`]);
//! - every failing or warning verify check;
//! - whether a formula's value is saved in the file, was computed on read, or
//!   could not be computed (and why).
//!
//! The one limit on that: a list stops at 30 lines and then says "+N more"
//! (an edit that repairs 300 formulas would otherwise print 300 lines), and a
//! single warning stops at 400 characters and says how much was cut. The count
//! is always exact, and `--full` has every line.

use serde_json::{Map, Value};

/// JSON whose object keys keep the order they were written in (serde_json's
/// own `Map` sorts them, which would print rows as "10", "11", "4", "5").
#[derive(Debug, Clone)]
pub enum J {
    V(Value),
    O(Vec<(String, J)>),
    A(Vec<J>),
}

impl J {
    pub fn write(&self, out: &mut String) {
        match self {
            J::V(v) => out.push_str(&serde_json::to_string(v).expect("json serializes")),
            J::A(items) => {
                out.push('[');
                for (i, x) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    x.write(out);
                }
                out.push(']');
            }
            J::O(pairs) => {
                out.push('{');
                for (i, (k, v)) in pairs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::to_string(k).expect("json serializes"));
                    out.push(':');
                    v.write(out);
                }
                out.push('}');
            }
        }
    }

    pub fn line(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }
}

impl From<Value> for J {
    fn from(v: Value) -> Self {
        J::V(v)
    }
}
impl From<&Value> for J {
    fn from(v: &Value) -> Self {
        J::V(v.clone())
    }
}
impl From<&str> for J {
    fn from(s: &str) -> Self {
        J::V(Value::String(s.to_string()))
    }
}
impl From<String> for J {
    fn from(s: String) -> Self {
        J::V(Value::String(s))
    }
}
impl From<usize> for J {
    fn from(n: usize) -> Self {
        J::V(Value::from(n))
    }
}
impl From<bool> for J {
    fn from(b: bool) -> Self {
        J::V(Value::Bool(b))
    }
}
impl From<Vec<String>> for J {
    fn from(v: Vec<String>) -> Self {
        J::A(v.into_iter().map(J::from).collect())
    }
}
impl From<Obj> for J {
    fn from(o: Obj) -> Self {
        J::O(o.0)
    }
}

/// An object under construction, keys in insertion order.
#[derive(Debug, Default, Clone)]
pub struct Obj(pub Vec<(String, J)>);

impl Obj {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn put(&mut self, key: &str, v: impl Into<J>) -> &mut Self {
        self.0.push((key.to_string(), v.into()));
        self
    }
    pub fn put_first(&mut self, key: &str, v: impl Into<J>) -> &mut Self {
        self.0.insert(0, (key.to_string(), v.into()));
        self
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    fn has(&self, key: &str) -> bool {
        self.0.iter().any(|(k, _)| k == key)
    }
    /// Copy `keys` from `src` in this order (when present and not null), then
    /// every other key of `src` except `drop`, so an engine field this module
    /// does not know about is still shown.
    fn take(&mut self, src: &Map<String, Value>, keys: &[&str], drop: &[&str]) {
        for k in keys {
            if let Some(v) = src.get(*k).filter(|v| !v.is_null()) {
                if !self.has(k) {
                    self.put(k, v);
                }
            }
        }
        for (k, v) in src {
            if !keys.contains(&k.as_str()) && !drop.contains(&k.as_str()) && !self.has(k) {
                self.put(k, v);
            }
        }
    }
}

// ---------------------------------------------------------------- small helpers

fn col_index(letters: &str) -> Option<u32> {
    if letters.is_empty() || !letters.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    Some(
        letters
            .bytes()
            .fold(0u32, |n, b| n * 26 + (b - b'A') as u32 + 1),
    )
}

fn col_letters(mut n: u32) -> String {
    let mut s = vec![];
    while n > 0 {
        s.push(b'A' + ((n - 1) % 26) as u8);
        n = (n - 1) / 26;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

/// "C12" -> (12, 3).
fn split_addr(addr: &str) -> Option<(u32, u32)> {
    let addr = addr.replace('$', "");
    let digits = addr.find(|c: char| c.is_ascii_digit())?;
    let col = col_index(&addr[..digits])?;
    let row = addr[digits..].parse().ok()?;
    Some((row, col))
}

fn cell_name(row: u32, col: u32) -> String {
    format!("{}{row}", col_letters(col))
}

/// Cells as the fewest A1 ranges: vertical runs first, then runs of equal
/// height side by side become one box.
fn a1_ranges(cells: &[(u32, u32)]) -> String {
    let mut by_col: Vec<(u32, u32)> = cells.iter().map(|&(r, c)| (c, r)).collect();
    by_col.sort_unstable();
    by_col.dedup();
    let mut runs: Vec<(u32, u32, u32)> = vec![]; // (col, r1, r2)
    for (c, r) in by_col {
        match runs.last_mut() {
            Some(last) if last.0 == c && last.2 + 1 == r => last.2 = r,
            _ => runs.push((c, r, r)),
        }
    }
    let mut boxes: Vec<(u32, u32, u32, u32)> = vec![]; // (c1, c2, r1, r2)
    for (c, r1, r2) in runs {
        match boxes
            .iter_mut()
            .find(|b| b.1 + 1 == c && b.2 == r1 && b.3 == r2)
        {
            Some(b) => b.1 = c,
            None => boxes.push((c, c, r1, r2)),
        }
    }
    const SHOW: usize = 12;
    let mut out: Vec<String> = boxes
        .iter()
        .take(SHOW)
        .map(|&(c1, c2, r1, r2)| {
            if c1 == c2 && r1 == r2 {
                cell_name(r1, c1)
            } else {
                format!("{}:{}", cell_name(r1, c1), cell_name(r2, c2))
            }
        })
        .collect();
    if boxes.len() > SHOW {
        out.push(format!("+{} more", boxes.len() - SHOW));
    }
    out.join(",")
}

/// A JSON value as short plain text (for one-line change descriptions):
/// strings bare, arrays comma-joined, objects as `key=value` pairs.
fn text(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join(","),
        Value::Object(o) => o
            .iter()
            .map(|(k, v)| format!("{k}={}", text(v)))
            .collect::<Vec<_>>()
            .join(" "),
        other => other.to_string(),
    }
}

/// The first `show` lines, then "+N more" (a count is never lost; `--full`
/// lists them all).
fn capped(mut lines: Vec<String>, show: usize) -> Vec<String> {
    // "+1 more" costs as much as the line it hides
    if lines.len() > show + 1 {
        let more = lines.len() - show;
        lines.truncate(show);
        lines.push(format!("+{more} more"));
    }
    lines
}

fn is_true(v: Option<&Value>) -> bool {
    v.and_then(Value::as_bool).unwrap_or(false)
}

/// Drop object entries that say nothing: null, false, empty list.
fn without_empty(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(_, v)| {
                    !(v.is_null()
                        || *v == &Value::Bool(false)
                        || v.as_array().is_some_and(|a| a.is_empty()))
                })
                .map(|(k, v)| (k.clone(), without_empty(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(without_empty).collect()),
        other => other.clone(),
    }
}

// ---------------------------------------------------------------- cells

/// One engine cell (`{addr, value, type, formula?, iso?, computed?,
/// uncomputed?, formula_error?}`) as the smallest unambiguous JSON: a constant
/// is its bare value, a formula cell is `{"f": formula, "v": value}`, a date
/// carries `"date"`. A field this function does not know is kept under its
/// own name. `number_format` is the caller's to place.
///
/// The engine marks a formula whose result is not saved in the file:
/// `computed` (the value shown was calculated on read) or `uncomputed` (it
/// could not be; the value is null and the field says why). With `hoist` the
/// caller lists those cells once per read instead of once per cell
/// ([`read`]); without it the marks stay on the cell.
fn cell(c: &Value, hoist: bool) -> J {
    const KNOWN: &[&str] = &["addr", "value", "type", "formula", "iso", "number_format"];
    const MARKS: &[&str] = &["computed", "uncomputed"];
    let value = c.get("value").cloned().unwrap_or(Value::Null);
    let formula = c.get("formula");
    let iso = c.get("iso");
    let date_without_iso = c.get("type").is_some_and(|t| t == "date") && iso.is_none();
    let extra: Vec<(&String, &Value)> = c
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, v)| !KNOWN.contains(&k.as_str()) && !v.is_null())
        .filter(|(k, _)| !(hoist && MARKS.contains(&k.as_str())))
        .collect();
    if formula.is_none() && iso.is_none() && !date_without_iso && extra.is_empty() {
        return J::V(value);
    }
    let mut o = Obj::new();
    if let Some(f) = formula {
        o.put("f", f);
    }
    o.put("v", value);
    if let Some(d) = iso {
        o.put("date", d);
    }
    if date_without_iso {
        o.put("type", "date");
    }
    for (k, v) in extra {
        o.put(k, v);
    }
    o.into()
}

// ---------------------------------------------------------------- outline

/// `{"sheets", "names", ...}`: the engine's outline without what the rest
/// already says (row/column counts next to `used_range`, a count next to the
/// list it counts, padding nulls in samples). The revision is left to
/// `--full`: `--expect` is optional, no agent in the blocks experiment used
/// it, and a stale one costs a refused call (AUDIT T5).
pub fn outline(format: &str, o: &Value, budget: usize) -> J {
    if let (Some(map), "docx") = (o.as_object(), format) {
        return docx_outline(map, budget);
    }
    if let (Some(map), "pptx") = (o.as_object(), format) {
        return pptx_outline(map, budget);
    }
    let (Some(map), true) = (o.as_object(), format == "xlsx") else {
        let mut out = Obj::new();
        out.put("format", format).put("outline", o);
        return out.into();
    };
    let mut out = Obj::new();
    if let Some(sheets) = map.get("sheets").and_then(Value::as_array) {
        out.put("sheets", J::A(sheets.iter().map(outline_sheet).collect()));
    }
    if is_true(map.get("truncated")) {
        out.put(
            "truncated",
            format!("cut to fit --budget {budget}: raise --budget, or read FILE SHEET / names / charts for detail"),
        );
    }
    out.take(
        map,
        &[
            "sheet_count",
            "tables",
            "pivots",
            "names",
            "names_count",
            "names_more",
            "charts",
            "charts_count",
            "images",
            "images_count",
            "stale_formula_cells",
        ],
        &["format", "sheets", "truncated", "hint"],
    );
    out.into()
}

/// The docx outline in reading order: stories, headings, then the review
/// and structure summaries; the cut note says how to see what was left out.
fn docx_outline(map: &Map<String, Value>, budget: usize) -> J {
    let mut out = Obj::new();
    out.put("format", "docx");
    if is_true(map.get("truncated")) {
        out.put(
            "truncated",
            format!("cut to fit --budget {budget}: raise --budget, or read FILE stories / comments / revisions / tables for detail"),
        );
    }
    out.take(
        map,
        &[
            "stories",
            "stories_omitted",
            "headings",
            "headings_omitted",
            "tables",
            "comments",
            "revisions",
            "protection",
            "track_revisions",
        ],
        &["format", "truncated", "hint"],
    );
    out.into()
}

/// The pptx outline: the slides (position, title, layout, section), then
/// sections, custom shows and object counts; the cut note says how to see
/// what was left out.
fn pptx_outline(map: &Map<String, Value>, budget: usize) -> J {
    let mut out = Obj::new();
    out.put("format", "pptx");
    if is_true(map.get("truncated")) {
        out.put(
            "truncated",
            format!("cut to fit --budget {budget}: raise --budget, or read FILE slides / sections / s3 for detail"),
        );
    }
    out.take(
        map,
        &[
            "slide_count",
            "slide_size",
            "slides",
            "slides_omitted",
            "sections",
            "custom_shows",
            "charts",
            "images",
            "tables",
            "masters",
        ],
        &["format", "truncated", "hint"],
    );
    out.into()
}

fn outline_sheet(s: &Value) -> J {
    let Some(map) = s.as_object() else {
        return s.into(); // last-resort outline: sheet names only
    };
    let mut o = Obj::new();
    for k in ["name", "state", "kind", "used_range"] {
        if let Some(v) = map.get(k).filter(|v| !v.is_null()) {
            o.put(k, v);
        }
    }
    if map.get("formulas").and_then(Value::as_u64).unwrap_or(0) > 0 {
        o.put("formulas", &map["formulas"]);
    }
    for k in ["header_row", "headers", "headers_more"] {
        if let Some(v) = map.get(k) {
            o.put(k, v);
        }
    }
    let first_cell = map
        .get("used_range")
        .and_then(Value::as_str)
        .and_then(|u| split_addr(u.split(':').next().unwrap_or(u)));
    // labels in the leftmost column are what a reader assumes anyway
    if let Some(lc) = map.get("label_col").and_then(Value::as_str) {
        if first_cell.map(|(_, c)| col_letters(c)).as_deref() != Some(lc) {
            o.put("label_col", lc);
        }
    }
    // the same rows-by-number layout as `read`, without the header row
    // (`headers` has it) and without padding
    if let Some(sample) = map.get("sample") {
        let from = sample["from"].as_str().and_then(split_addr).map(|(r, _)| r);
        let header = map.get("header_row").and_then(Value::as_u64);
        let mut rows = Obj::new();
        for (i, r) in sample["rows"].as_array().into_iter().flatten().enumerate() {
            let mut r = r.as_array().cloned().unwrap_or_default();
            while r.last().is_some_and(Value::is_null) {
                r.pop();
            }
            let n = from.unwrap_or(1) as u64 + i as u64;
            if !r.is_empty() && Some(n) != header {
                rows.put(&n.to_string(), Value::Array(r));
            }
        }
        if !rows.is_empty() {
            o.put("sample", rows);
        }
    }
    // the list of ranges when the engine gave one, else the count
    for (count, ranges) in [
        ("validations", "validation_ranges"),
        ("conditional_formats", "conditional_format_ranges"),
    ] {
        if let Some(v) = map.get(ranges).or_else(|| map.get(count)) {
            o.put(count, v);
        }
    }
    let mut dropped = vec![
        "formulas",
        "header_row",
        "headers",
        "headers_more",
        "label_col",
        "sample",
        "validations",
        "validation_ranges",
        "conditional_formats",
        "conditional_format_ranges",
    ];
    if map.get("used_range").is_some_and(|u| !u.is_null()) {
        dropped.extend(["rows", "cols"]);
    }
    o.take(
        map,
        &["merged", "protected", "tables", "blocks", "ambiguous"],
        &dropped,
    );
    o.into()
}

// ---------------------------------------------------------------- read

/// A cell-range read becomes `rows: {"5": ["Starter", 1000, {"f": "=B5*C5",
/// "v": 10000}]}`: one array per non-empty row, starting at the first column
/// of `range`, the same layout `set_range` takes. Number formats are listed
/// once per format instead of once per cell, and so are the formulas whose
/// value is not saved in the file: `computed_not_saved` (the `v` shown was
/// calculated on read) and `uncomputed` (reason -> cells; their `v` is null).
/// Word comment and revision pages are shortened by [`review_page`]. Other
/// reads (names, charts, pivots, parts...) lose only the echo of the target
/// and the hint.
pub fn read(v: &Value) -> J {
    let Some(map) = v.as_object() else {
        return v.into();
    };
    let rows = map.get("rows").and_then(Value::as_array);
    let is_cells = rows.is_some_and(|rows| {
        rows.iter()
            .all(|r| r.get("row").is_some() && r.get("cells").is_some_and(Value::is_array))
    });
    if !(is_cells && map.contains_key("sheet") && map.contains_key("range")) {
        if !map.contains_key("target") {
            return v.into(); // a package part (formats without an engine)
        }
        if let Some(key @ ("comments" | "revisions")) = map["target"].as_str() {
            if map.get(key).is_some_and(Value::is_array) {
                return review_page(map, key);
            }
        }
        let mut o = Obj::new();
        o.take(map, &[], &["target", "hint"]);
        return o.into();
    }
    let rows = rows.expect("checked above");
    let range = map["range"].as_str().unwrap_or_default();
    let first_col = range
        .split(':')
        .next()
        .map(|a| a.trim_matches(|c: char| !c.is_ascii_uppercase()))
        .and_then(col_index);
    let all: Vec<&Value> = rows
        .iter()
        .flat_map(|r| r["cells"].as_array().into_iter().flatten())
        .collect();
    let min_col = all
        .iter()
        .filter_map(|c| split_addr(c["addr"].as_str()?))
        .map(|(_, c)| c)
        .min();
    // a row range ("4:9") names no column: the arrays then start at column A
    let c1 = first_col.unwrap_or(1).min(min_col.unwrap_or(u32::MAX));

    let mut out = Obj::new();
    out.put("sheet", &map["sheet"]).put("range", range);
    if first_col != Some(c1) {
        out.put("first_col", col_letters(c1));
    }
    for k in ["table", "columns"] {
        if let Some(x) = map.get(k) {
            out.put(k, x);
        }
    }
    let mut formats: Vec<(String, Vec<(u32, u32)>)> = vec![];
    let mut computed: Vec<(u32, u32)> = vec![];
    let mut uncomputed: Vec<(String, Vec<(u32, u32)>)> = vec![];
    let mut body = Obj::new();
    for r in rows {
        let mut placed: Vec<(u32, J)> = vec![];
        for c in r["cells"].as_array().into_iter().flatten() {
            let Some((row, col)) = c["addr"].as_str().and_then(split_addr) else {
                continue;
            };
            if let Some(code) = c.get("number_format").and_then(Value::as_str) {
                match formats.iter_mut().find(|(f, _)| f == code) {
                    Some((_, cells)) => cells.push((row, col)),
                    None => formats.push((code.to_string(), vec![(row, col)])),
                }
            }
            if is_true(c.get("computed")) {
                computed.push((row, col));
            }
            if let Some(why) = c.get("uncomputed").filter(|w| !w.is_null()) {
                let why = text(why);
                match uncomputed.iter_mut().find(|(w, _)| *w == why) {
                    Some((_, cells)) => cells.push((row, col)),
                    None => uncomputed.push((why, vec![(row, col)])),
                }
            }
            placed.push((col, cell(c, true)));
        }
        let last = placed.iter().map(|(c, _)| *c).max().unwrap_or(c1);
        let gaps = (last + 1 - c1) as usize - placed.len();
        let key = r["row"].to_string();
        if gaps >= 6 && gaps > 2 * placed.len() {
            // a few cells far apart: name the columns instead of padding
            let mut o = Obj::new();
            for (col, j) in placed {
                o.put(&col_letters(col), j);
            }
            body.put(&key, o);
        } else {
            let mut arr = vec![J::V(Value::Null); (last + 1 - c1) as usize];
            for (col, j) in placed {
                arr[(col - c1) as usize] = j;
            }
            body.put(&key, J::A(arr));
        }
    }
    out.put("rows", body);
    if !formats.is_empty() {
        let mut f = Obj::new();
        for (code, cells) in &formats {
            f.put(code, a1_ranges(cells));
        }
        out.put("number_formats", f);
    }
    if !computed.is_empty() {
        out.put("computed_not_saved", a1_ranges(&computed));
    }
    if !uncomputed.is_empty() {
        let mut u = Obj::new();
        for (why, cells) in &uncomputed {
            u.put(why, a1_ranges(cells));
        }
        out.put("uncomputed", u);
    }
    // whatever else the engine says about this read (calc_note, ...)
    out.take(
        map,
        &["calc_note"],
        &[
            "target",
            "hint",
            "sheet",
            "range",
            "rows",
            "table",
            "columns",
            "offset",
            "returned_rows",
            "next_offset",
            "total_rows",
        ],
    );
    if let Some(next) = map.get("next_offset").filter(|n| !n.is_null()) {
        out.put("next_offset", next);
        if let Some(t) = map.get("total_rows") {
            out.put("total_rows", t);
        }
    }
    out.into()
}

/// Keys a comment or revision keeps in front, in this order: what an op
/// names it by, then who, where and what.
const REVIEW_KEYS: &[&str] = &["id", "kind", "author", "at", "anchor", "text"];

/// A Word `comments` or `revisions` page with shorter items: keys whose value
/// is null or empty are left out, and a key with the same value on every item
/// of the page (the date
/// of a batch of revisions, a single author) is said once, in
/// `same_for_all`. A body address loses its `body/` (`p12`, as everywhere
/// else). Ids, text, anchors and every other value stay.
fn review_page(map: &Map<String, Value>, key: &str) -> J {
    let items: Vec<Map<String, Value>> = map[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|m| {
            m.iter()
                .filter(|(_, v)| !is_empty_value(v))
                .map(|(k, v)| match (k.as_str(), v.as_str()) {
                    // "p12" is the body's p12, as in the outline's headings
                    ("at", Some(a)) if a.starts_with("body/p") => {
                        (k.clone(), Value::from(&a["body/".len()..]))
                    }
                    _ => (k.clone(), v.clone()),
                })
                .collect()
        })
        .collect();
    let mut same = Obj::new();
    let mut common: Vec<&str> = vec![];
    if items.len() > 1 {
        for (k, v) in &items[0] {
            if matches!(k.as_str(), "id" | "text" | "anchor") {
                continue;
            }
            if items.iter().all(|m| m.get(k) == Some(v)) {
                same.put(k, v);
                common.push(k);
            }
        }
    }
    let rows: Vec<J> = items
        .iter()
        .map(|m| {
            let mut o = Obj::new();
            for k in REVIEW_KEYS {
                if let Some(v) = m.get(*k).filter(|_| !common.contains(k)) {
                    o.put(k, v);
                }
            }
            o.take(m, &[], &[REVIEW_KEYS, &common].concat());
            o.into()
        })
        .collect();
    let mut out = Obj::new();
    out.take(
        map,
        &["total", "offset"],
        &["target", "hint", key, "next_offset"],
    );
    if !same.is_empty() {
        out.put("same_for_all", same);
    }
    out.put(key, J::A(rows));
    if let Some(n) = map.get("next_offset") {
        out.put("next_offset", n);
    }
    out.into()
}

fn is_empty_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

// ---------------------------------------------------------------- find, explain

/// `{"count", "matches": {address: value}}`; a formula match shows
/// `{"f": formula text, "v": value}`.
pub fn find(v: &Value) -> J {
    let Some(map) = v.as_object() else {
        return v.into();
    };
    let matches = map.get("matches").and_then(Value::as_array);
    // a workbook search has cell addresses; anything else (a docx search, the
    // generic engine's part search) is passed through. A docx search with no
    // exact match but near variants has an empty `matches`: pass it through
    // too, so its `variants` are not dropped
    let Some(matches) = matches.filter(|m| {
        m.iter().all(|x| x.get("addr").is_some()) && !(m.is_empty() && map.contains_key("variants"))
    }) else {
        return v.into();
    };
    let mut out = Obj::new();
    out.put("count", map.get("count").unwrap_or(&Value::Null));
    let mut m = Obj::new();
    for x in matches {
        let addr = x["addr"].as_str().unwrap_or_default();
        let value = x.get("value").cloned().unwrap_or(Value::Null);
        if x["in"] == "formula" {
            let mut o = Obj::new();
            o.put("f", x.get("snippet").unwrap_or(&Value::Null))
                .put("v", value);
            m.put(addr, o);
        } else if value.is_string() {
            m.put(addr, x.get("snippet").unwrap_or(&value));
        } else {
            m.put(addr, value);
        }
    }
    out.put("matches", m);
    if is_true(map.get("truncated")) {
        out.put(
            "truncated",
            format!(
                "showing {} of {}; narrow the query or raise --limit",
                matches.len(),
                map.get("count").unwrap_or(&Value::Null)
            ),
        );
    }
    out.into()
}

/// What a cell holds, what it reads and what reads it, without the echoes.
pub fn explain(v: &Value) -> J {
    let Some(map) = v.as_object() else {
        return v.into();
    };
    if !(map.contains_key("dependents") && map.contains_key("range")) {
        return v.into(); // the generic engine's part relationships
    }
    let mut out = Obj::new();
    out.put("range", &map["range"]);
    if let Some(c) = map.get("cell") {
        out.put("cell", cell(c, false));
        if let Some(f) = c.get("number_format") {
            out.put("number_format", f);
        }
    }
    if let Some(precs) = map.get("precedents").and_then(Value::as_array) {
        let list = precs
            .iter()
            .map(|p| {
                let mut o = Obj::new();
                o.put("range", &p["range"]);
                let values = p["values"].as_array().cloned().unwrap_or_default();
                let mut vals = Obj::new();
                let mut computed = vec![];
                for x in &values {
                    let addr = x["addr"].as_str().unwrap_or_default();
                    // listed once per range, as in `read`; a cell address
                    // that cannot be parsed keeps its own mark
                    match split_addr(addr).filter(|_| is_true(x.get("computed"))) {
                        Some(at) => {
                            computed.push(at);
                            let mut x = x.clone();
                            if let Some(o) = x.as_object_mut() {
                                o.remove("computed");
                            }
                            vals.put(addr, cell(&x, false));
                        }
                        None => {
                            vals.put(addr, cell(x, false));
                        }
                    }
                }
                o.put("values", vals);
                if !computed.is_empty() {
                    o.put("computed_not_saved", a1_ranges(&computed));
                }
                let n = p["nonempty_cells"].as_u64().unwrap_or(0) as usize;
                if n > values.len() {
                    o.put("nonempty_cells", n);
                }
                J::from(o)
            })
            .collect();
        out.put("precedents", J::A(list));
    }
    if let Some(d) = map.get("dependents") {
        let direct = d["direct"].as_array().cloned().unwrap_or_default();
        let indirect: Vec<Value> = d["transitive"]
            .as_array()
            .map(|t| t.iter().filter(|x| !direct.contains(x)).cloned().collect())
            .unwrap_or_default();
        let mut o = Obj::new();
        o.put("direct", Value::Array(direct));
        if !indirect.is_empty() {
            o.put("indirect", Value::Array(indirect));
        }
        if is_true(d.get("capped")) {
            o.put("total", d.get("transitive_count").unwrap_or(&Value::Null));
        }
        out.put("dependents", o);
    }
    for k in ["validation", "conditional_formats"] {
        if let Some(x) = map.get(k) {
            out.put(k, without_empty(x));
        }
    }
    out.take(
        map,
        &[
            "defined_name",
            "table",
            "merged",
            "formulas_inside",
            "names_used",
            "tables_used",
            "unresolved",
            "in_names",
            "in_charts",
        ],
        &["target", "range", "cell", "precedents", "dependents"],
    );
    out.into()
}

// ---------------------------------------------------------------- receipts

/// Above this many lines per cause, the rest is counted, not listed.
const SHOW_CONSEQUENCES: usize = 30;
const SHOW_EXAMPLES: usize = 3;
/// Requested changes to named objects are spelled out up to this many per kind.
const SHOW_NAMED: usize = 4;

/// `location` starts with a kind ("name:X", "chart:...", "table:T").
fn kind_in_location(loc: &str) -> bool {
    loc.split_once(':')
        .is_some_and(|(k, _)| !k.is_empty() && k.bytes().all(|b| b.is_ascii_lowercase()))
}

fn item_line(i: &Value, missing_after: &str, with_what: bool) -> String {
    let loc = i["location"].as_str().unwrap_or_default();
    let what = i["what"].as_str().unwrap_or_default();
    let before = i.get("before").filter(|v| !v.is_null());
    let after = i.get("after").filter(|v| !v.is_null());
    // "formula" / "cells" say nothing the values do not; "name:X" says its kind
    let plain = matches!(what, "formula" | "cells" | "value" | "cached_value");
    let what = if !with_what || plain || kind_in_location(loc) {
        String::new()
    } else {
        format!("{what} ")
    };
    match (before, after) {
        (Some(b), Some(a)) => {
            let (b, a) = (text(b), text(a));
            // a moved or regrown range: "Sheet!A7:D7 -> A8:D8"
            match loc.strip_suffix(a.as_str()) {
                Some(sheet) if sheet.ends_with('!') => format!("{what}{sheet}{b} -> {a}"),
                _ => format!("{what}{loc} {b} -> {a}"),
            }
        }
        (None, Some(a)) => format!("{what}{loc} {}", text(a)),
        (Some(b), None) => format!("{what}{loc} {} -> {missing_after}", text(b)),
        (None, None) => format!("{what}{loc}"),
    }
}

/// The receipt's items as `{requested, shifted, repaired, side_effects,
/// recalculated}`:
/// - `requested`: a count per kind (the agent wrote them). A named object the
///   op changed (a table's range, a name, a chart series) is spelled out as
///   `before -> after`, because the agent did not write the `before`;
/// - `repaired`, `side_effects`: every change, one line each;
/// - `shifted`, `recalculated`: a few examples and "+N more".
pub fn changes(receipt: &Value) -> Obj {
    let none = vec![];
    let items = receipt["items"].as_array().unwrap_or(&none);
    // a document has no cell grid to fold changes into: every requested
    // change says where it landed
    let docx = receipt["format"] == "docx" || receipt["format"] == "pptx";
    let mut requested: Vec<(String, usize, Vec<String>)> = vec![];
    let (mut shifted, mut repaired, mut side, mut recalc) = (vec![], vec![], vec![], vec![]);
    for i in items {
        match i["cause"].as_str().unwrap_or_default() {
            "requested" => {
                let what = i["what"].as_str().unwrap_or("change");
                let scalar = |k: &str| {
                    i.get(k)
                        .is_some_and(|v| v.is_string() || v.is_number() || v.is_boolean())
                };
                let named = kind_in_location(i["location"].as_str().unwrap_or_default())
                    && scalar("before")
                    && scalar("after");
                let line = (named || docx).then(|| item_line(i, "removed", false));
                match requested.iter_mut().find(|(w, _, _)| w == what) {
                    Some((_, n, lines)) => {
                        *n += 1;
                        lines.extend(line);
                    }
                    None => requested.push((what.to_string(), 1, line.into_iter().collect())),
                }
            }
            "shifted" => shifted.push(item_line(i, "removed", true)),
            "repaired" => repaired.push(item_line(i, "removed", true)),
            // no `after`: the saved result was cleared and not computed
            "recalculated" => recalc.push(item_line(i, "?", true)),
            _ => side.push(item_line(i, "removed", true)),
        }
    }
    let mut out = Obj::new();
    if !requested.is_empty() {
        let mut r = Obj::new();
        for (what, n, lines) in requested {
            if docx {
                r.put(&what, capped(lines, SHOW_CONSEQUENCES));
            } else if lines.len() == n && n <= SHOW_NAMED {
                r.put(&what, lines);
            } else {
                r.put(&what, n);
            }
        }
        out.put("requested", r);
    }
    for (key, lines, show) in [
        ("shifted", shifted, SHOW_EXAMPLES),
        ("repaired", repaired, SHOW_CONSEQUENCES),
        ("side_effects", side, SHOW_CONSEQUENCES),
        ("recalculated", recalc, SHOW_EXAMPLES),
    ] {
        if !lines.is_empty() {
            out.put(key, capped(lines, show));
        }
    }
    out
}

/// Warnings, shortened. Two bookkeeping lines are not warnings and are left
/// out: "new revision: X" (the session's revision; it is not the revision of
/// the saved file, and agents passed it to `--expect`), and "recalculated N
/// formula value(s) with IronCalc" (the `recalculated` list says it). The
/// `grow_adjacent` lists are rewritten: ranges that grew are already under
/// `repaired`; ranges that did NOT grow keep every name. Warnings that repeat
/// per cell are grouped with a count. Anything else is kept whole up to
/// `LONG` characters, and past `SHOW` warnings the rest is counted.
pub fn warnings(receipt: &Value) -> Vec<String> {
    const LONG: usize = 400;
    const SHOW: usize = 30;
    let none = vec![];
    let repaired = receipt["items"]
        .as_array()
        .unwrap_or(&none)
        .iter()
        .filter(|i| i["cause"] == "repaired")
        .count();
    let mut out: Vec<String> = vec![];
    for w in receipt["warnings"].as_array().unwrap_or(&none) {
        let Some(w) = w.as_str() else { continue };
        if w.starts_with("new revision: ") {
            continue;
        }
        if w.starts_with("recalculated ") && w.ends_with(" formula value(s) with IronCalc") {
            continue;
        }
        out.push(shorten(w, repaired, LONG));
    }
    let mut out = group_repeats(out);
    if out.len() > SHOW + 1 {
        let more = out.len() - SHOW;
        out.truncate(SHOW);
        out.push(format!("+{more} more warnings: --full"));
    }
    out
}

fn shorten(w: &str, repaired: usize, long: usize) -> String {
    const LIST: &str = " (locations as before the insert): ";
    if let Some((head, list)) = w.split_once(LIST) {
        // "grow_adjacent: 7 range(s) that ended on row 6 were extended ..."
        if let Some(count) = head.strip_prefix("grow_adjacent: ") {
            let n: usize = count
                .split(' ')
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(usize::MAX);
            if n <= repaired {
                return format!("{head} (each is listed under repaired)");
            }
        }
        // "... were NOT extended (Excel semantics), so they do not cover ...:
        //  <list>. To include them, plan/apply this insert again ..."
        if let Some((what, rest)) = head.split_once(", right before the inserted ") {
            if rest.contains("NOT extended") {
                let new = rest.split(", and").next().unwrap_or_default();
                let list = list.split(". To include them").next().unwrap_or(list);
                return format!(
                    "{what} and were NOT extended over the inserted {new}: {list}. To extend them, apply the insert to the unedited file with \"grow_adjacent\":true, or repoint each one"
                );
            }
        }
    }
    if w.chars().count() > long {
        let head: String = w.chars().take(long).collect();
        return format!(
            "{head}... [+{} characters: --full]",
            w.chars().count() - long
        );
    }
    w.to_string()
}

/// "Sheet!A1: text", "Sheet!A2: text", "Sheet!A3: text" -> one line with a count.
fn group_repeats(lines: Vec<String>) -> Vec<String> {
    fn parts(l: &str) -> Option<(&str, &str)> {
        l.split_once(": ").filter(|(head, _)| !head.contains("; "))
    }
    let mut out: Vec<String> = vec![];
    let mut done: Vec<&str> = vec![];
    for l in &lines {
        let Some((_, tail)) = parts(l) else {
            out.push(l.clone());
            continue;
        };
        let heads: Vec<String> = lines
            .iter()
            .filter_map(|x| parts(x).filter(|p| p.1 == tail).map(|p| p.0.to_string()))
            .collect();
        if heads.len() < 3 {
            out.push(l.clone());
        } else if !done.contains(&tail) {
            done.push(tail);
            let n = heads.len();
            out.push(format!("{n} x {tail} ({})", capped(heads, 5).join(", ")));
        }
    }
    out
}

/// The body shared by `plan`, `apply` and `new`: changes and warnings.
pub fn report(receipt: &Value, change_key: &str) -> Obj {
    let mut out = Obj::new();
    let c = changes(receipt);
    if !c.is_empty() {
        out.put(change_key, c);
    }
    let w = warnings(receipt);
    if !w.is_empty() {
        out.put("warnings", w);
    }
    for k in ["skipped_duplicate_ops", "refused"] {
        if let Some(x) = receipt.get(k).filter(|x| !x.is_null()) {
            out.put(k, x);
        }
    }
    out
}

// ---------------------------------------------------------------- verify

fn not_passing(report: &Value) -> Vec<&Value> {
    report["checks"]
        .as_array()
        .map(|c| {
            c.iter()
                .filter(|c| matches!(c["status"].as_str(), Some("fail" | "warn")))
                .collect()
        })
        .unwrap_or_default()
}

/// `verify FILE`: `{"passed": true}`, plus every failing or warning check
/// exactly as the engine reports it.
pub fn verify(report: &Value) -> J {
    let mut out = Obj::new();
    out.put("passed", report.get("passed").unwrap_or(&Value::Null));
    let checks = not_passing(report);
    if !checks.is_empty() {
        out.put("checks", J::A(checks.into_iter().map(J::from).collect()));
    }
    out.into()
}

/// The `verify` field of `apply` / `new`: "passed" when nothing needs
/// attention; `{"passed": true, "warnings": [..]}` with one line per warning
/// check (name, detail, locations); and every failing check when it failed.
/// `options_shown`: the refusal printed next to it already lists the checks'
/// fix options.
pub fn verify_field(report: &Value, options_shown: bool) -> J {
    const SHOW_LOCATIONS: usize = 5;
    let checks = not_passing(report);
    let mut out = Obj::new();
    if !is_true(report.get("passed")) {
        out.put("passed", false);
        let list = checks
            .into_iter()
            .map(|c| {
                let mut c = c.clone();
                if options_shown {
                    if let Some(o) = c.as_object_mut() {
                        o.remove("options");
                    }
                }
                J::V(c)
            })
            .collect();
        out.put("checks", J::A(list));
        return out.into();
    }
    if checks.is_empty() {
        return "passed".into();
    }
    let lines: Vec<String> = checks
        .iter()
        .map(|c| {
            let locations: Vec<String> = c["locations"]
                .as_array()
                .into_iter()
                .flatten()
                .map(text)
                .collect();
            let mut line = format!(
                "{}: {}",
                c["name"].as_str().unwrap_or_default(),
                c["detail"].as_str().unwrap_or_default()
            );
            if !locations.is_empty() {
                line.push_str(": ");
                line.push_str(&capped(locations, SHOW_LOCATIONS).join("; "));
            }
            line
        })
        .collect();
    out.put("passed", true).put("warnings", lines);
    out.into()
}

// ---------------------------------------------------------------- schema

pub type Fields = (&'static str, Vec<&'static str>, Vec<&'static str>);

const ACK: &str = "acknowledge_protection";

fn signature(name: &str, example: &Value, fields: &[Fields]) -> String {
    let (req, opt): (Vec<String>, Vec<String>) = match fields.iter().find(|f| f.0 == name) {
        Some((_, req, opt)) => (
            req.iter().map(|s| s.to_string()).collect(),
            opt.iter().map(|s| s.to_string()).collect(),
        ),
        // an engine without field lists: every field of the example
        None => (
            example
                .as_object()
                .map(|o| {
                    o.keys()
                        .filter(|k| !matches!(k.as_str(), "op" | "note"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
            vec![],
        ),
    };
    let star = if opt.iter().any(|o| o == ACK) {
        "*"
    } else {
        ""
    };
    let all: Vec<String> = req
        .into_iter()
        .chain(
            opt.into_iter()
                .filter(|o| o != ACK)
                .map(|o| format!("{o}?")),
        )
        .collect();
    format!("{name}{star} {{{}}}", all.join(", "))
}

/// One line per op: `insert_rows {sheet, before, count?, ...}`.
pub fn schema(full: &Value, fields: &[Fields]) -> J {
    let ops = full["ops"].as_array().filter(|o| !o.is_empty());
    let (Some(ops), Some(map)) = (ops, full.as_object()) else {
        return full.into(); // read-only format: the engine's note says so
    };
    let mut out = Obj::new();
    out.put("format", &map["format"]);
    out.put(
        "ops",
        ops.iter()
            .map(|o| signature(o["op"].as_str().unwrap_or_default(), o, fields))
            .collect::<Vec<_>>(),
    );
    match map.get("notes").and_then(Value::as_str) {
        // an engine that words its own notes (docx)
        Some(notes) => out.put("notes", notes),
        None => out.put(
            "notes",
            format!("? = optional. * = also takes acknowledge_protection? (protected sheets). Every op takes id? (a retry with the same id is skipped). target: Sheet1!B4, 'Q3 Model'!A1:D9, table:Name, name:Name. One op with an example and its rules: {} schema OP", lumeo_core::program()),
        ),
    };
    out.into()
}

/// `schema OP`: required and optional fields, the engine's example and note,
/// and the op's escape flags (`escapes`: flags a refusal offers when it
/// applies; they are not part of the one-line signatures).
pub fn schema_op(full: &Value, fields: &[Fields], escapes: &[&str], op: &str) -> Option<J> {
    let example = full["ops"].as_array()?.iter().find(|o| o["op"] == op)?;
    let mut out = Obj::new();
    out.put("op", op);
    if let Some((_, req, opt)) = fields.iter().find(|f| f.0 == op) {
        out.put(
            "required",
            req.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        );
        out.put(
            "optional",
            opt.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        );
    }
    let mut ex = example.clone();
    let note = ex.as_object_mut().and_then(|o| o.remove("note"));
    out.put("example", ex);
    if let Some(n) = note {
        out.put("note", n);
    }
    if example.get("acknowledge_protection").is_none()
        && fields.iter().any(|f| f.0 == op && f.2.contains(&ACK))
    {
        if let Some(a) = full["common"].get(ACK) {
            out.put(ACK, a);
        }
    }
    if !escapes.is_empty() {
        let mut e = Obj::new();
        for flag in escapes {
            e.put(flag, full["common"].get(*flag).unwrap_or(&Value::Null));
        }
        out.put("escape_flags", e);
    }
    Some(out.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_keep_their_order_and_the_line_is_json() {
        let mut o = Obj::new();
        o.put("zeta", 1usize).put("alpha", "x\"y");
        let mut rows = Obj::new();
        rows.put("10", json!([1])).put("4", json!([2]));
        o.put("rows", rows);
        let line = J::from(o).line();
        assert_eq!(
            line,
            r#"{"zeta":1,"alpha":"x\"y","rows":{"10":[1],"4":[2]}}"#
        );
        assert!(serde_json::from_str::<Value>(&line).is_ok());
    }

    #[test]
    fn ranges_merge_into_boxes() {
        assert_eq!(
            a1_ranges(&[(5, 3), (6, 3), (5, 4), (6, 4), (7, 4)]),
            "C5:C6,D5:D7"
        );
        assert_eq!(a1_ranges(&[(5, 3), (6, 3), (5, 4), (6, 4)]), "C5:D6");
        assert_eq!(a1_ranges(&[(1, 27)]), "AA1");
        assert_eq!(split_addr("$AB$12"), Some((12, 28)));
    }

    #[test]
    fn cells_never_hide_a_formula_or_how_its_value_was_obtained() {
        let inline = |v: Value| cell(&v, false).line();
        let hoisted = |v: Value| cell(&v, true).line();
        assert_eq!(inline(json!({"addr":"A1","value":5,"type":"number"})), "5");
        assert_eq!(
            inline(json!({"addr":"A1","value":5,"formula":"=2+3"})),
            r#"{"f":"=2+3","v":5}"#
        );
        assert_eq!(
            inline(json!({"addr":"A1","value":46000,"type":"date","iso":"2025-12-10"})),
            r#"{"v":46000,"date":"2025-12-10"}"#
        );
        // not saved in the file: calculated on read, or not calculable
        let computed = json!({"addr":"A1","value":5,"formula":"=2+3","computed":true});
        assert_eq!(
            inline(computed.clone()),
            r#"{"f":"=2+3","v":5,"computed":true}"#
        );
        assert_eq!(hoisted(computed), r#"{"f":"=2+3","v":5}"#);
        let unknown =
            json!({"addr":"A1","value":null,"type":"unknown","formula":"=X()","uncomputed":"why"});
        assert_eq!(
            inline(unknown.clone()),
            r#"{"f":"=X()","v":null,"uncomputed":"why"}"#
        );
        assert_eq!(hoisted(unknown), r#"{"f":"=X()","v":null}"#);
        // an error written in the formula text stays on the cell
        assert_eq!(
            hoisted(
                json!({"addr":"A1","value":1,"formula":"=IFERROR(#REF!,1)","formula_error":"#REF!"})
            ),
            r##"{"f":"=IFERROR(#REF!,1)","v":1,"formula_error":"#REF!"}"##
        );
        // a field the engine adds later is shown, not dropped
        assert_eq!(
            hoisted(json!({"addr":"A1","value":5,"type":"number","later":"x"})),
            r#"{"v":5,"later":"x"}"#
        );
    }

    #[test]
    fn a_read_lists_unsaved_values_once() {
        let v = json!({"sheet":"S","range":"A1:C2","target":"S","next_offset":null,"calc_note":"n",
            "rows":[{"row":1,"cells":[{"addr":"A1","value":1},
                                      {"addr":"B1","value":2,"formula":"=A1+1","computed":true},
                                      {"addr":"C1","value":3,"formula":"=B1+1","computed":true}]},
                    {"row":2,"cells":[{"addr":"A2","value":null,"formula":"=X()","uncomputed":"no value was computed"},
                                      {"addr":"B2","value":4,"formula":"=2+2"}]}]});
        assert_eq!(
            read(&v).line(),
            r#"{"sheet":"S","range":"A1:C2","rows":{"1":[1,{"f":"=A1+1","v":2},{"f":"=B1+1","v":3}],"2":[{"f":"=X()","v":null},{"f":"=2+2","v":4}]},"computed_not_saved":"B1:C1","uncomputed":{"no value was computed":"A2"},"calc_note":"n"}"#
        );
    }

    #[test]
    fn sparse_rows_name_their_columns() {
        let v = json!({"sheet":"S","range":"A1:Z1","target":"S","next_offset":null,
            "rows":[{"row":1,"cells":[{"addr":"A1","value":"a"},{"addr":"Z1","value":"z"}]},
                    {"row":2,"cells":[{"addr":"B2","value":1},{"addr":"C2","value":2}]}]});
        assert_eq!(
            read(&v).line(),
            r#"{"sheet":"S","range":"A1:Z1","rows":{"1":{"A":"a","Z":"z"},"2":[null,1,2]}}"#
        );
        // a row range names no column: say where the arrays start
        let v = json!({"sheet":"S","range":"4:5","target":"S!4:5",
            "rows":[{"row":4,"cells":[{"addr":"B4","value":1}]}]});
        assert_eq!(
            read(&v).line(),
            r#"{"sheet":"S","range":"4:5","first_col":"A","rows":{"4":[null,1]}}"#
        );
    }

    #[test]
    fn warnings_are_shortened_not_dropped() {
        let grown = "grow_adjacent: 2 range(s) that ended on row 6 were extended to cover the inserted 7:7 (locations as before the insert): formula S!B7 (=SUM(B5:B6)); name N (S!$A$5:$D$6)";
        let kept = "2 range(s) end on row 6, right before the inserted 7:7, and were NOT extended (Excel semantics), so they do not cover the new row(s) (locations as before the insert): formula S!B7 (=SUM(B5:B6)); name N (S!$A$5:$D$6). To include them, plan/apply this insert again on the unedited file (undo first in a session) with \"grow_adjacent\": true ({\"op\":\"insert_rows\"}), or fix each one with set_defined_name";
        let r = json!({"items":[{"cause":"repaired"},{"cause":"repaired"}],
            "warnings":[grown, kept, "new revision: abc-r1", "recalculated 4 formula value(s) with IronCalc",
                        "S!A1: stored as text", "S!A2: stored as text", "S!A3: stored as text"]});
        let w = warnings(&r);
        assert_eq!(w.len(), 3, "{w:?}");
        assert_eq!(w[0], "grow_adjacent: 2 range(s) that ended on row 6 were extended to cover the inserted 7:7 (each is listed under repaired)");
        assert!(
            w[1].starts_with(
                "2 range(s) end on row 6 and were NOT extended over the inserted 7:7: formula"
            ),
            "{}",
            w[1]
        );
        for name in [
            "formula S!B7 (=SUM(B5:B6))",
            "name N (S!$A$5:$D$6)",
            "grow_adjacent",
        ] {
            assert!(w[1].contains(name), "{}", w[1]);
        }
        assert!(w[1].len() < kept.len());
        assert_eq!(w[2], "3 x stored as text (S!A1, S!A2, S!A3)");
        // the grown list is kept when `repaired` does not carry it
        let r = json!({"items":[], "warnings":[grown]});
        assert_eq!(warnings(&r), [grown]);
        // an unknown long warning keeps its start and says how much was cut
        let long = "x".repeat(900);
        let w = warnings(&json!({"warnings":[long]}));
        assert!(w[0].ends_with("[+500 characters: --full]") && w[0].len() < 450);
        // very many distinct warnings: the first 30 and a count
        let many: Vec<String> = (0..50)
            .map(|i| format!("S!A{i}: value {i} is odd"))
            .collect();
        let w = warnings(&json!({"warnings": many}));
        assert_eq!(w.len(), 31);
        assert_eq!(w[30], "+20 more warnings: --full");
    }

    #[test]
    fn item_lines() {
        let line = |v: Value| item_line(&v, "removed", true);
        assert_eq!(
            line(
                json!({"location":"'P'!B8","what":"formula","before":"SUM(B5:B6)","after":"SUM(B5:B7)"})
            ),
            "'P'!B8 SUM(B5:B6) -> SUM(B5:B7)"
        );
        assert_eq!(
            line(json!({"location":"'P'!A8:D8","what":"cells","before":"A7:D7","after":"A8:D8"})),
            "'P'!A7:D7 -> A8:D8"
        );
        assert_eq!(
            line(json!({"location":"'P'!D5:D7","what":"cf_ref","before":"D5:D6","after":"D5:D7"})),
            "cf_ref 'P'!D5:D6 -> D5:D7"
        );
        assert_eq!(
            line(
                json!({"location":"name:Rows","what":"defined_name","before":"P!$A$5:$D$6","after":"P!$A$5:$D$7"})
            ),
            "name:Rows P!$A$5:$D$6 -> P!$A$5:$D$7"
        );
        assert_eq!(
            line(
                json!({"location":"P!7:7","what":"style","after":{"cells":["C7","D7"],"source":"6:6"}})
            ),
            "style P!7:7 cells=C7,D7 source=6:6"
        );
        assert_eq!(
            item_line(
                &json!({"location":"P!B8","what":"cached_value","before":1750}),
                "?",
                true
            ),
            "P!B8 1750 -> ?"
        );
    }
}
