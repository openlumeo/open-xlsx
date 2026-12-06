//! Cell formatting: read `styles.xml` on demand and append new `<xf>`,
//! `<font>`, `<fill>`, `<border>` and `<numFmt>` entries when an op needs a
//! combination the workbook does not have yet.
//!
//! Existing entries are never edited, removed or reordered, so every `s`
//! index already used by a cell keeps its meaning. New entries are appended
//! to the end of their list (with `count` updated) and the rest of the part is
//! copied byte for byte. An identical existing entry is reused instead of
//! appending a duplicate.

use crate::model::builtin_format;
use crate::xml::{attr_list, esc_attr, Doc, Splicer, K};
use lumeo_core::{Refusal, RefusalKind, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Formatting categories that `copy_format` can copy.
pub const CATEGORIES: &[&str] = &[
    "number_format",
    "font",
    "fill",
    "border",
    "alignment",
    "protection",
];

/// One `<xf>` of `cellXfs`: its attributes in order and its child elements.
#[derive(Debug, Clone, PartialEq)]
pub struct Xf {
    pub attrs: Vec<(String, String)>,
    pub alignment: Option<String>,
    pub protection: Option<String>,
    /// Other children (e.g. extLst), raw.
    pub other: String,
}

impl Xf {
    fn default_xf() -> Xf {
        Xf {
            attrs: ["numFmtId", "fontId", "fillId", "borderId", "xfId"]
                .iter()
                .map(|k| (k.to_string(), "0".to_string()))
                .collect(),
            alignment: None,
            protection: None,
            other: String::new(),
        }
    }
    pub fn get(&self, k: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
    }
    pub fn id(&self, k: &str) -> u32 {
        self.get(k).and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    }
    pub fn set(&mut self, k: &str, v: &str) {
        match self.attrs.iter_mut().find(|(a, _)| a == k) {
            Some(x) => x.1 = v.to_string(),
            None => self.attrs.push((k.to_string(), v.to_string())),
        }
    }
    fn prot_flag(&self, name: &str, default: bool) -> bool {
        self.protection
            .as_deref()
            .and_then(|p| crate::xml::get_attr(p, name))
            .map(|v| !(v == "0" || v == "false"))
            .unwrap_or(default)
    }
    pub fn locked(&self) -> bool {
        self.prot_flag("locked", true)
    }
    pub fn hidden(&self) -> bool {
        self.prot_flag("hidden", false)
    }
    /// Comparison key: attributes as a sorted set plus children.
    fn key(&self) -> String {
        let mut a = self.attrs.clone();
        a.sort();
        format!(
            "{a:?}|{:?}|{:?}|{}",
            self.alignment, self.protection, self.other
        )
    }
    fn to_xml(&self, p: &str) -> String {
        let mut s = format!("<{p}xf");
        for (k, v) in &self.attrs {
            s.push_str(&format!(" {k}=\"{}\"", esc_attr(v)));
        }
        let body = format!(
            "{}{}{}",
            self.alignment.as_deref().unwrap_or(""),
            self.protection.as_deref().unwrap_or(""),
            self.other
        );
        if body.is_empty() {
            s.push_str("/>");
        } else {
            s.push_str(&format!(">{body}</{p}xf>"));
        }
        s
    }
}

/// Requested changes for `set_style` / `set_number_format`, already validated.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StyleChange {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<Option<String>>,
    pub strike: Option<bool>,
    pub font_name: Option<String>,
    pub font_size: Option<f64>,
    /// ARGB hex, e.g. "FFFF0000".
    pub font_color: Option<String>,
    /// Some(None) = no fill; Some(Some(argb)) = solid fill.
    pub fill: Option<Option<String>>,
    pub number_format: Option<String>,
    pub horizontal: Option<String>,
    pub vertical: Option<String>,
    pub wrap: Option<bool>,
    /// Line style for all four sides; "none" clears.
    pub border: Option<String>,
    pub locked: Option<bool>,
    pub hidden: Option<bool>,
}

impl StyleChange {
    pub fn is_empty(&self) -> bool {
        *self == StyleChange::default()
    }
    pub fn touches_protection(&self) -> bool {
        self.locked.is_some() || self.hidden.is_some()
    }
}

/// A list container in styles.xml (`fonts`, `fills`, ...).
struct List {
    /// Event index of the container, if present.
    at: Option<usize>,
    items: Vec<String>,
    added: Vec<String>,
    /// `canonical` of the entries, in order, worked out on first use (a
    /// `styles:` read asks for one entry per look).
    norms: Vec<String>,
}

impl List {
    fn len(&self) -> usize {
        self.items.len() + self.added.len()
    }
    fn get(&self, i: usize) -> Option<&str> {
        if i < self.items.len() {
            Some(&self.items[i])
        } else {
            self.added.get(i - self.items.len()).map(|s| s.as_str())
        }
    }
    /// Index of an identical entry, appending it when there is none.
    fn intern(&mut self, raw: String) -> u32 {
        let norm = canonical(&raw);
        for i in self.norms.len()..self.len() {
            self.norms.push(canonical(self.get(i).unwrap_or("")));
        }
        if let Some(i) = self.norms.iter().position(|n| *n == norm) {
            return i as u32;
        }
        self.added.push(raw);
        self.norms.push(norm);
        (self.len() - 1) as u32
    }
}

/// Writer-independent form of a font / fill / border / numFmt element:
/// local names, sorted attributes, `val="1"` flags as bare flags, and the
/// defaults that mean "nothing" (an empty border side, a pattern fill with
/// no type) made explicit, so an equivalent existing entry is reused.
fn canonical(raw: &str) -> String {
    let Ok(doc) = Doc::parse(raw, "style") else {
        return raw.to_string();
    };
    let Some(root) = doc.root() else {
        return raw.to_string();
    };
    fn walk(doc: &Doc, i: usize, parent: &str, out: &mut String) {
        let name = doc.local(i);
        let mut attrs: Vec<(String, String)> = attr_list(doc.raw(i))
            .into_iter()
            .filter(|(k, _)| !k.starts_with("xmlns"))
            .collect();
        if matches!(
            name,
            "b" | "i" | "strike" | "outline" | "shadow" | "condense" | "extend"
        ) {
            attrs.retain(|(k, v)| !(k == "val" && (v == "1" || v == "true")));
        }
        if name == "patternFill" && !attrs.iter().any(|(k, _)| k == "patternType") {
            attrs.push(("patternType".into(), "none".into()));
        }
        let kids = doc.children(i);
        let side = matches!(
            name,
            "left"
                | "right"
                | "top"
                | "bottom"
                | "diagonal"
                | "start"
                | "end"
                | "vertical"
                | "horizontal"
        );
        if parent == "border" && side && attrs.is_empty() && kids.is_empty() {
            return;
        }
        attrs.sort();
        out.push('<');
        out.push_str(name);
        for (k, v) in attrs {
            out.push_str(&format!(" {k}={v:?}"));
        }
        out.push('>');
        let mut parts: Vec<String> = kids
            .into_iter()
            .map(|c| {
                let mut s = String::new();
                walk(doc, c, name, &mut s);
                s
            })
            .collect();
        if matches!(name, "font" | "border" | "patternFill") {
            parts.sort();
        }
        out.push_str(&parts.concat());
        out.push_str(&format!("</{name}>"));
    }
    let mut out = String::new();
    walk(&doc, root, "", &mut out);
    out
}

/// Editable view of a styles part.
pub struct StyleBook<'a> {
    pub part: String,
    xml: &'a str,
    doc: Doc<'a>,
    root: usize,
    p: String,
    fonts: List,
    fills: List,
    borders: List,
    num_fmts: List,
    /// Custom number formats (id, code), existing then added.
    codes: Vec<(u32, String)>,
    xfs_at: Option<usize>,
    xfs: Vec<Xf>,
    added_xfs: Vec<Xf>,
}

fn raw_children(doc: &Doc, i: usize, local: &str) -> Vec<String> {
    doc.children(i)
        .into_iter()
        .filter(|&c| doc.local(c) == local)
        .map(|c| {
            let (a, b) = doc.span(c);
            doc.src[a..b].to_string()
        })
        .collect()
}

impl<'a> StyleBook<'a> {
    pub fn parse(xml: &'a str, part: &str) -> Result<StyleBook<'a>> {
        let doc = Doc::parse(xml, part)?;
        let root = doc.root().ok_or_else(|| {
            Refusal::new(RefusalKind::CorruptPart, "styles part has no root element").at(part)
        })?;
        if doc.local(root) != "styleSheet" {
            return Err(Refusal::new(
                RefusalKind::CorruptPart,
                "styles part does not start with <styleSheet>",
            )
            .at(part));
        }
        let p = doc.prefix(root).to_string();
        let top = |name: &str| doc.child(root, name);
        let list = |name: &str, item: &str| -> List {
            let at = top(name);
            List {
                at,
                items: at.map(|i| raw_children(&doc, i, item)).unwrap_or_default(),
                added: vec![],
                norms: vec![],
            }
        };
        let fonts = list("fonts", "font");
        let fills = list("fills", "fill");
        let borders = list("borders", "border");
        let num_fmts = list("numFmts", "numFmt");
        let mut codes = vec![];
        if let Some(n) = num_fmts.at {
            for c in doc.children(n) {
                if doc.local(c) == "numFmt" {
                    if let (Some(id), Some(code)) = (
                        doc.attr(c, "numFmtId").and_then(|v| v.parse().ok()),
                        doc.attr(c, "formatCode"),
                    ) {
                        codes.push((id, code));
                    }
                }
            }
        }
        let xfs_at = top("cellXfs");
        let mut xfs = vec![];
        if let Some(cx) = xfs_at {
            for x in doc.children(cx) {
                if doc.local(x) != "xf" {
                    continue;
                }
                let mut xf = Xf {
                    attrs: attr_list(doc.raw(x)),
                    alignment: None,
                    protection: None,
                    other: String::new(),
                };
                for ch in doc.children(x) {
                    let (a, b) = doc.span(ch);
                    let raw = doc.src[a..b].to_string();
                    match doc.local(ch) {
                        "alignment" => xf.alignment = Some(raw),
                        "protection" => xf.protection = Some(raw),
                        _ => xf.other.push_str(&raw),
                    }
                }
                xfs.push(xf);
            }
        }
        Ok(StyleBook {
            part: part.to_string(),
            xml,
            doc,
            root,
            p,
            fonts,
            fills,
            borders,
            num_fmts,
            codes,
            xfs_at,
            xfs,
            added_xfs: vec![],
        })
    }

    pub fn xf_count(&self) -> usize {
        self.xfs.len() + self.added_xfs.len()
    }

    /// The xf at index `i` (index 0 or a default when out of range).
    pub fn xf(&self, i: u32) -> Xf {
        let i = i as usize;
        if i < self.xfs.len() {
            self.xfs[i].clone()
        } else if let Some(x) = self.added_xfs.get(i - self.xfs.len()) {
            x.clone()
        } else {
            self.xfs.first().cloned().unwrap_or_else(Xf::default_xf)
        }
    }

    /// Index of an identical xf, appending one when there is none.
    pub fn intern_xf(&mut self, xf: Xf) -> u32 {
        let k = xf.key();
        if let Some(i) = self
            .xfs
            .iter()
            .chain(self.added_xfs.iter())
            .position(|x| x.key() == k)
        {
            return i as u32;
        }
        self.added_xfs.push(xf);
        (self.xf_count() - 1) as u32
    }

    /// Format code of an xf ("General" for 0 / unknown ids).
    pub fn format_code(&self, xf: &Xf) -> String {
        let id = xf.id("numFmtId");
        if let Some((_, c)) = self.codes.iter().find(|(i, _)| *i == id) {
            return c.clone();
        }
        builtin_format(id).unwrap_or("General").to_string()
    }

    /// Compact description of an xf for receipts.
    pub fn describe(&self, index: u32) -> Value {
        let xf = self.xf(index);
        let font = self
            .fonts
            .get(xf.id("fontId") as usize)
            .map(font_summary)
            .unwrap_or(json!({}));
        let mut v = json!({
            "xf": index,
            "number_format": self.format_code(&xf),
            "locked": xf.locked(),
        });
        if font.as_object().is_some_and(|o| !o.is_empty()) {
            v["font"] = font;
        }
        if let Some(f) = self.fills.get(xf.id("fillId") as usize) {
            if let Some(c) = fill_color(f) {
                v["fill"] = json!(c);
            }
        }
        if xf.hidden() {
            v["hidden"] = json!(true);
        }
        v
    }

    /// What a cell with this xf looks like, in the field names `set_style`
    /// takes, leaving out everything that is the workbook default (General,
    /// the default font's name and size, no fill, no border, locked). These
    /// attributes alone do not say how the format is stored (a font that
    /// names no size prints like one of the default size): [`StyleBook::look`]
    /// adds that.
    pub fn summary(&self, index: u32) -> serde_json::Map<String, Value> {
        let xf = self.xf(index);
        let mut o = serde_json::Map::new();
        let code = self.format_code(&xf);
        if !code.eq_ignore_ascii_case("general") {
            o.insert("number_format".into(), json!(code));
        }
        let val = |raw: &str, child: &str| -> Option<String> {
            child_raw(raw, child).and_then(|t| crate::xml::get_attr(&t, "val"))
        };
        if let Some(font) = self.fonts.get(xf.id("fontId") as usize) {
            let flag = |n: &str| {
                child_raw(font, n).is_some_and(|t| {
                    crate::xml::get_attr(&t, "val")
                        .map(|x| !(x == "0" || x == "false" || x == "none"))
                        .unwrap_or(true)
                })
            };
            for (tag, key) in [("b", "bold"), ("i", "italic"), ("strike", "strike")] {
                if flag(tag) {
                    o.insert(key.into(), json!(true));
                }
            }
            if flag("u") {
                o.insert(
                    "underline".into(),
                    json!(val(font, "u").unwrap_or_else(|| "single".into())),
                );
            }
            let base = self.fonts.get(0).unwrap_or("");
            // "11.0" and "11" are one size
            let val = |raw: &str, tag: &str| {
                val(raw, tag).map(|v| match v.trim().parse::<f64>() {
                    Ok(n) if tag == "sz" => crate::model::fmt_num(n),
                    _ => v,
                })
            };
            for (tag, key) in [("name", "font_name"), ("sz", "font_size")] {
                let v = val(font, tag);
                if v.is_some() && v != val(base, tag) {
                    let v = v.unwrap_or_default();
                    o.insert(
                        key.into(),
                        match v.parse::<f64>() {
                            Ok(n) if tag == "sz" => crate::model::num_json(n),
                            _ => json!(v),
                        },
                    );
                }
            }
            if let Some(c) = child_raw(font, "color").and_then(|t| crate::xml::get_attr(&t, "rgb"))
            {
                o.insert("font_color".into(), json!(c));
            }
        }
        if let Some(c) = self
            .fills
            .get(xf.id("fillId") as usize)
            .and_then(fill_color)
        {
            o.insert("fill".into(), json!(c));
        }
        if let Some(b) = self.borders.get(xf.id("borderId") as usize) {
            // `border` is one line style on all four sides, which is what
            // set_style takes; any other border is spelled out by `look`
            let side = |s: &str| child_raw(b, s).and_then(|t| crate::xml::get_attr(&t, "style"));
            let left = side("left").filter(|s| s != "none");
            if left.is_some() && ["right", "top", "bottom"].iter().all(|s| side(s) == left) {
                o.insert("border".into(), json!(left));
            }
        }
        let truthy = |v: String| !(v == "0" || v == "false");
        if let Some(a) = &xf.alignment {
            for (attr, key) in [("horizontal", "horizontal"), ("vertical", "vertical")] {
                if let Some(v) = crate::xml::get_attr(a, attr) {
                    o.insert(key.into(), json!(v));
                }
            }
            // true, or false when the file says so in so many words
            if let Some(v) = crate::xml::get_attr(a, "wrapText") {
                o.insert("wrap".into(), json!(truthy(v)));
            }
        }
        // locked / hidden as the file states them; nothing stated is the
        // default (locked, not hidden) and is left out
        if let Some(p) = &xf.protection {
            for key in ["locked", "hidden"] {
                if let Some(v) = crate::xml::get_attr(p, key) {
                    o.insert(key.into(), json!(truthy(v)));
                }
            }
        }
        o
    }

    /// One cell format as `styles:` prints it: the attributes of
    /// [`StyleBook::summary`] plus, under `also`, everything in the stored
    /// format that those attributes do not say. "Do not say" is exact: the
    /// attributes are given to `set_style` on a cell with the default format
    /// (through [`StyleBook::apply_change`], the code the op runs), and
    /// whatever the stored format has or lacks compared with that result is
    /// listed. So two formats print the same only when they are stored the
    /// same, and a format without `also` is one `set_style` rebuilds exactly
    /// on a default cell (a "theme:N" / "indexed:N" fill aside: the op takes
    /// rgb colours only).
    ///
    /// "Stored the same" compares the records the xf points to, element by
    /// element: number format code, font, fill, border, alignment,
    /// protection, the named cell style, quotePrefix / pivotButton and other
    /// xf children. Spelling does not count (see `Flat`), and neither do
    /// the xf's `apply*` flags or which index a record has.
    ///
    /// Takes `&mut self` because working out what `set_style` would write
    /// appends to the book's lists; a book parsed for a read is never saved.
    pub fn look(&mut self, index: u32) -> Look {
        let xf = self.xf(index);
        let mut print = self.summary(index);
        let rebuilt = {
            let ch = change_of(&print);
            self.apply_change(&Xf::default_xf(), &ch)
        };
        let stored = self.stored(&xf);
        let mut implied = self.stored(&rebuilt);
        // a theme or indexed fill colour is printed as "theme:4", which
        // set_style does not take: state what that attribute means instead
        if let Some((kind, n)) = print
            .get("fill")
            .and_then(Value::as_str)
            .and_then(|f| f.split_once(':'))
        {
            if let Some(fg) = implied.fill.get_mut("fgColor") {
                *fg = BTreeMap::from([(kind.to_string(), n.to_string())]);
            }
        }
        // a font that names no font has no family, scheme or charset to go
        // with it either: "no name" covers them (one that keeps any prints
        // it, e.g. "family=2")
        if !stored.font.contains_key("name") {
            for k in ["family", "scheme", "charset"] {
                implied.font.remove(k);
            }
        }
        let mut notes: Vec<String> = vec![];
        if stored.number_format != implied.number_format {
            notes.push(format!("number_format: {}", stored.number_format));
        }
        for (label, s, i) in [
            ("font", &stored.font, &implied.font),
            ("fill", &stored.fill, &implied.fill),
            ("border", &stored.border, &implied.border),
            ("alignment", &stored.alignment, &implied.alignment),
            ("protection", &stored.protection, &implied.protection),
        ] {
            if let Some(d) = deviation(s, i, label == "border") {
                notes.push(format!("{label}: {d}"));
            }
        }
        notes.extend(stored.rest.iter().cloned());
        if !notes.is_empty() {
            print.insert("also".into(), json!(notes.join("; ")));
        }
        Look {
            key: stored.key(),
            print,
        }
    }

    /// The format an xf points to, resolved from the lists.
    fn stored(&self, xf: &Xf) -> Stored {
        let id = xf.id("numFmtId");
        let number_format = match self.codes.iter().find(|(i, _)| *i == id) {
            Some((_, c)) if c.eq_ignore_ascii_case("general") => "General".to_string(),
            Some((_, c)) => c.clone(),
            None => match builtin_format(id) {
                Some(c) => c.to_string(),
                // a built-in id whose code depends on the locale
                None => format!("numFmtId={id}"),
            },
        };
        let record = |l: &List, k: &str| l.get(xf.id(k) as usize).map(flatten).unwrap_or_default();
        let mut rest = vec![];
        let style = xf.id("xfId");
        if style != 0 {
            rest.push(format!(
                "cell style: {}",
                self.cell_style_name(style)
                    .unwrap_or_else(|| format!("xfId={style}"))
            ));
        }
        let mut extra: Vec<String> = ["quotePrefix", "pivotButton"]
            .iter()
            .filter(|k| xf.get(k).is_some_and(|v| v == "1" || v == "true"))
            .map(|k| k.to_string())
            .collect();
        // other children (an extLst): named here, compared whole in the key
        if let Ok(doc) = Doc::parse(&xf.other, "xf") {
            let mut i = 0;
            while i < doc.evs.len() {
                if doc.evs[i].is_open() {
                    extra.push(doc.local(i).to_string());
                    i = doc.evs[i].close;
                }
                i += 1;
            }
        }
        if !extra.is_empty() {
            rest.push(format!("xf: {}", extra.join(", ")));
        }
        Stored {
            number_format,
            font: record(&self.fonts, "fontId"),
            fill: record(&self.fills, "fillId"),
            border: record(&self.borders, "borderId"),
            alignment: xf.alignment.as_deref().map(flatten).unwrap_or_default(),
            protection: xf.protection.as_deref().map(flatten).unwrap_or_default(),
            rest,
            other: xf.other.clone(),
        }
    }

    /// Name of the named cell style (`cellStyles`) that has this `xfId`.
    fn cell_style_name(&self, xf_id: u32) -> Option<String> {
        let list = self.doc.child(self.root, "cellStyles")?;
        self.doc
            .children(list)
            .into_iter()
            .find(|&c| self.doc.attr(c, "xfId").and_then(|v| v.trim().parse().ok()) == Some(xf_id))
            .and_then(|c| self.doc.attr(c, "name"))
    }

    fn num_fmt_id(&mut self, code: &str) -> u32 {
        if code.eq_ignore_ascii_case("general") {
            return 0;
        }
        if let Some((id, _)) = self.codes.iter().find(|(_, c)| c == code) {
            return *id;
        }
        if let Some(id) = (0..=49u32).find(|&i| builtin_format(i) == Some(code)) {
            return id;
        }
        let id = self
            .codes
            .iter()
            .map(|(i, _)| *i + 1)
            .max()
            .unwrap_or(164)
            .max(164);
        self.codes.push((id, code.to_string()));
        let p = self.p.clone();
        self.num_fmts.added.push(format!(
            "<{p}numFmt numFmtId=\"{id}\" formatCode=\"{}\"/>",
            esc_attr(code)
        ));
        id
    }

    /// `base` with the categories in `what` taken from `src`.
    pub fn merge(&self, base: &Xf, src: &Xf, what: &[&str]) -> Xf {
        let mut x = base.clone();
        for w in what {
            match *w {
                "number_format" => {
                    x.set("numFmtId", &src.id("numFmtId").to_string());
                    x.set("applyNumberFormat", "1");
                }
                "font" => {
                    x.set("fontId", &src.id("fontId").to_string());
                    x.set("applyFont", "1");
                }
                "fill" => {
                    x.set("fillId", &src.id("fillId").to_string());
                    x.set("applyFill", "1");
                }
                "border" => {
                    x.set("borderId", &src.id("borderId").to_string());
                    x.set("applyBorder", "1");
                }
                "alignment" => {
                    x.alignment = src.alignment.clone();
                    x.set("applyAlignment", "1");
                }
                "protection" => {
                    x.protection = src.protection.clone();
                    x.set("applyProtection", "1");
                }
                _ => {}
            }
        }
        x
    }

    /// `base` with a `set_style` change applied (may append fonts etc.).
    pub fn apply_change(&mut self, base: &Xf, ch: &StyleChange) -> Xf {
        let p = self.p.clone();
        let mut x = base.clone();
        let font_change = ch.bold.is_some()
            || ch.italic.is_some()
            || ch.underline.is_some()
            || ch.strike.is_some()
            || ch.font_name.is_some()
            || ch.font_size.is_some()
            || ch.font_color.is_some();
        if font_change {
            let cur = self
                .fonts
                .get(base.id("fontId") as usize)
                .unwrap_or("")
                .to_string();
            let nf = edit_font(&cur, &p, ch);
            let id = self.fonts.intern(nf);
            x.set("fontId", &id.to_string());
            x.set("applyFont", "1");
        }
        if let Some(fill) = &ch.fill {
            let raw = match fill {
                None => format!("<{p}fill><{p}patternFill patternType=\"none\"/></{p}fill>"),
                Some(c) => format!(
                    "<{p}fill><{p}patternFill patternType=\"solid\"><{p}fgColor rgb=\"{c}\"/><{p}bgColor indexed=\"64\"/></{p}patternFill></{p}fill>"
                ),
            };
            // index 0 is the conventional "no fill"; reuse it when it is one
            let id = match fill {
                None if self
                    .fills
                    .get(0)
                    .is_some_and(|f| fill_color(f).is_none() && !f.contains("gray125")) =>
                {
                    0
                }
                _ => self.fills.intern(raw),
            };
            x.set("fillId", &id.to_string());
            x.set("applyFill", "1");
        }
        if let Some(b) = &ch.border {
            let side = |n: &str| {
                if b == "none" {
                    format!("<{p}{n}/>")
                } else {
                    format!("<{p}{n} style=\"{b}\"/>")
                }
            };
            let raw = format!(
                "<{p}border>{}{}{}{}<{p}diagonal/></{p}border>",
                side("left"),
                side("right"),
                side("top"),
                side("bottom")
            );
            let id = self.borders.intern(raw);
            x.set("borderId", &id.to_string());
            x.set("applyBorder", "1");
        }
        if let Some(code) = &ch.number_format {
            let id = self.num_fmt_id(code);
            x.set("numFmtId", &id.to_string());
            x.set("applyNumberFormat", "1");
        }
        if ch.horizontal.is_some() || ch.vertical.is_some() || ch.wrap.is_some() {
            let mut t = x
                .alignment
                .as_deref()
                .and_then(empty_tag)
                .unwrap_or_else(|| format!("<{p}alignment/>"));
            if let Some(h) = &ch.horizontal {
                t = crate::xml::set_attr(&t, "horizontal", h);
            }
            if let Some(v) = &ch.vertical {
                t = crate::xml::set_attr(&t, "vertical", v);
            }
            if let Some(w) = ch.wrap {
                t = crate::xml::set_attr(&t, "wrapText", if w { "1" } else { "0" });
            }
            x.alignment = Some(t);
            x.set("applyAlignment", "1");
        }
        if ch.touches_protection() {
            let mut t = x
                .protection
                .as_deref()
                .and_then(empty_tag)
                .unwrap_or_else(|| format!("<{p}protection/>"));
            if let Some(l) = ch.locked {
                t = crate::xml::set_attr(&t, "locked", if l { "1" } else { "0" });
            }
            if let Some(h) = ch.hidden {
                t = crate::xml::set_attr(&t, "hidden", if h { "1" } else { "0" });
            }
            x.protection = Some(t);
            x.set("applyProtection", "1");
        }
        x
    }

    /// True when the op could not be expressed without a cellXfs list.
    pub fn has_cell_xfs(&self) -> bool {
        self.xfs_at.is_some()
    }

    /// The new styles part, or None when nothing was appended.
    pub fn finish(&self) -> Option<String> {
        let lists: [(&List, &str); 4] = [
            (&self.num_fmts, "numFmts"),
            (&self.fonts, "fonts"),
            (&self.fills, "fills"),
            (&self.borders, "borders"),
        ];
        let added_xfs: Vec<String> = self.added_xfs.iter().map(|x| x.to_xml(&self.p)).collect();
        if lists.iter().all(|(l, _)| l.added.is_empty()) && added_xfs.is_empty() {
            return None;
        }
        // (position, end, text) edits in document order
        let mut edits: Vec<(usize, usize, String)> = vec![];
        let doc = &self.doc;
        let p = &self.p;
        let mut container = |at: Option<usize>, name: &str, total: usize, added: &[String]| {
            if added.is_empty() {
                return;
            }
            let body: String = added.concat();
            match at {
                Some(i) if doc.evs[i].kind == K::Start => {
                    let tag = doc.raw(i);
                    let tag = if crate::xml::get_attr(tag, "count").is_some() {
                        crate::xml::set_attr(tag, "count", &total.to_string())
                    } else {
                        tag.to_string()
                    };
                    edits.push((doc.evs[i].start, doc.evs[i].end, tag));
                    let close = doc.evs[doc.evs[i].close].start;
                    edits.push((close, close, body));
                }
                Some(i) => {
                    let tag = crate::xml::set_attr(doc.raw(i), "count", &total.to_string());
                    let open = crate::xml::open_of_empty(&tag);
                    edits.push((
                        doc.evs[i].start,
                        doc.evs[i].end,
                        format!("{open}{body}</{}>", doc.name(i)),
                    ));
                }
                None => {
                    // CT_Stylesheet order
                    const ORDER: &[&str] = &[
                        "numFmts",
                        "fonts",
                        "fills",
                        "borders",
                        "cellStyleXfs",
                        "cellXfs",
                        "cellStyles",
                        "dxfs",
                        "tableStyles",
                        "colors",
                        "extLst",
                    ];
                    let me = ORDER.iter().position(|n| *n == name).unwrap_or(0);
                    let pos = doc
                        .children(self.root)
                        .into_iter()
                        .find(|&c| {
                            ORDER
                                .iter()
                                .position(|n| *n == doc.local(c))
                                .is_some_and(|k| k > me)
                        })
                        .map(|c| doc.evs[c].start)
                        .unwrap_or_else(|| doc.evs[doc.evs[self.root].close].start);
                    edits.push((
                        pos,
                        pos,
                        format!("<{p}{name} count=\"{total}\">{body}</{p}{name}>"),
                    ));
                }
            }
        };
        for (l, name) in lists {
            container(l.at, name, l.len(), &l.added);
        }
        container(self.xfs_at, "cellXfs", self.xf_count(), &added_xfs);
        edits.sort_by_key(|e| (e.0, e.1));
        let mut sp = Splicer::new(self.xml);
        for (a, b, t) in edits {
            if a == b {
                sp.insert(a, &t);
            } else {
                sp.replace(a, b, &t);
            }
        }
        Some(sp.finish())
    }
}

/// One cell format as the `styles:` read shows it.
pub struct Look {
    /// The stored format, resolved from the lists: number format, font,
    /// fill, border, alignment, protection, named style and the xf's other
    /// settings. Equal keys = identical stored formatting.
    pub key: String,
    /// What is printed; empty for the default look.
    pub print: serde_json::Map<String, Value>,
}

/// A style record as its elements: path ("" = the record itself, "left",
/// "left.color") -> attributes. Only spelling is evened out (attribute and
/// child order, prefixes, `<b val="1"/>` = `<b/>`, hex case, "11.0" = "11");
/// whether a property is given at all is kept.
type Flat = BTreeMap<String, BTreeMap<String, String>>;

struct Stored {
    number_format: String,
    font: Flat,
    fill: Flat,
    border: Flat,
    alignment: Flat,
    protection: Flat,
    /// Named cell style, quotePrefix / pivotButton, other xf children: none
    /// of them is something `set_style` writes, so each is a note as it is.
    rest: Vec<String>,
    /// The xf's other children, raw (part of the key only).
    other: String,
}

impl Stored {
    fn key(&self) -> String {
        format!(
            "{:?}",
            (
                &self.number_format,
                &self.font,
                &self.fill,
                &self.border,
                &self.alignment,
                &self.protection,
                &self.rest,
                &self.other
            )
        )
    }
}

fn flatten(raw: &str) -> Flat {
    fn walk(doc: &Doc, i: usize, path: &str, out: &mut Flat) {
        let name = doc.local(i);
        let mut attrs: BTreeMap<String, String> = attr_list(doc.raw(i))
            .into_iter()
            .filter(|(k, _)| !k.starts_with("xmlns"))
            .map(|(k, v)| {
                let v = match v.as_str() {
                    "true" if name != "name" => "1".to_string(),
                    "false" if name != "name" => "0".to_string(),
                    _ if k == "rgb" => v.to_ascii_uppercase(),
                    _ => v,
                };
                (k, v)
            })
            .collect();
        let val = attrs.get("val").cloned();
        match (name, val.as_deref()) {
            // an on/off font property: off is the same as not there
            ("b" | "i" | "strike" | "outline" | "shadow" | "condense" | "extend", v) => {
                if v == Some("0") {
                    return;
                }
                attrs.remove("val");
            }
            ("u", Some("none")) => return,
            ("u", Some("single")) => {
                attrs.remove("val");
            }
            ("sz", Some(v)) => {
                if let Ok(n) = v.trim().parse::<f64>() {
                    attrs.insert("val".into(), crate::model::fmt_num(n));
                }
            }
            ("patternFill", _) => {
                attrs
                    .entry("patternType".into())
                    .or_insert_with(|| "none".into());
            }
            _ => {}
        }
        out.insert(path.to_string(), attrs);
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        for c in doc.children(i) {
            let n = seen.entry(doc.local(c)).or_insert(0);
            *n += 1;
            let mut p = if path.is_empty() {
                doc.local(c).to_string()
            } else {
                format!("{path}.{}", doc.local(c))
            };
            if *n > 1 {
                p.push_str(&format!("#{n}"));
            }
            walk(doc, c, &p, out);
        }
    }
    let mut out = Flat::new();
    let parsed = Doc::parse(raw, "style").ok();
    let Some((doc, root)) = parsed.as_ref().and_then(|d| Some((d, d.root()?))) else {
        // not one element: still something to compare
        out.insert(
            String::new(),
            BTreeMap::from([("raw".into(), raw.to_string())]),
        );
        return out;
    };
    // a pattern fill is described from its <patternFill>
    let kids = doc.children(root);
    let start = match kids[..] {
        [k] if doc.local(root) == "fill" && doc.local(k) == "patternFill" => k,
        _ => root,
    };
    walk(doc, start, "", &mut out);
    out
}

/// What `stored` has and lacks compared with `implied`, as text: "no name,
/// size", "color.theme=4, no scheme", "bottom.style=thin". None when they are
/// the same.
fn deviation(stored: &Flat, implied: &Flat, sides: bool) -> Option<String> {
    let label = |path: &str, attr: Option<&str>| -> String {
        let s = match (path, attr) {
            ("", None) => "empty element".to_string(),
            ("", Some(a)) => a.to_string(),
            (p, None) | (p, Some("val")) => p.to_string(),
            (p, Some(a)) => format!("{p}.{a}"),
        };
        match s.as_str() {
            "sz" => "size".to_string(),
            _ => s,
        }
    };
    let (mut has, mut lacks): (Vec<String>, Vec<String>) = (vec![], vec![]);
    for (path, attrs) in stored {
        let theirs = implied.get(path);
        if attrs.is_empty() && theirs.is_none() {
            has.push(label(path, None));
        }
        for (k, v) in attrs {
            if theirs.and_then(|t| t.get(k)) != Some(v) {
                has.push(format!("{}={}", label(path, Some(k)), short(v)));
            }
        }
        for k in theirs.into_iter().flat_map(|t| t.keys()) {
            if !attrs.contains_key(k) {
                lacks.push(label(path, Some(k)));
            }
        }
    }
    for path in implied.keys() {
        // an element inside a missing element goes without saying
        let parent_missing = path
            .rmatch_indices('.')
            .any(|(i, _)| !stored.contains_key(&path[..i]));
        if !stored.contains_key(path) && !parent_missing {
            lacks.push(if path.is_empty() {
                "element".to_string()
            } else {
                label(path, None)
            });
        }
    }
    if sides {
        has = fold_sides(has);
        lacks = fold_sides(lacks);
    }
    // the usual reading order (a line style before its colour), then by name
    const ORDER: &[&str] = &[
        "name",
        "size",
        "color",
        "family",
        "scheme",
        "charset",
        "all",
        "left",
        "right",
        "top",
        "bottom",
        "diagonal",
        "patternType",
        "fgColor",
        "bgColor",
    ];
    let rank = |s: &String| {
        let head = s.split(['.', '=']).next().unwrap_or("");
        ORDER.iter().position(|o| *o == head).unwrap_or(ORDER.len())
    };
    has.sort_by_key(|s| (rank(s), !s.contains(".style"), s.clone()));
    lacks.sort_by_key(|s| (rank(s), s.clone()));
    if !lacks.is_empty() {
        has.push(format!("no {}", lacks.join(", ")));
    }
    (!has.is_empty()).then(|| has.join(", "))
}

/// "left.x, right.x, top.x, bottom.x" -> "all.x" (a border drawn the same
/// on its four sides).
fn fold_sides(items: Vec<String>) -> Vec<String> {
    const SIDES: [&str; 4] = ["left", "right", "top", "bottom"];
    let tails: Vec<String> = items
        .iter()
        .filter_map(|s| s.strip_prefix("left"))
        .filter(|t| t.is_empty() || t.starts_with(['.', '=']))
        .map(str::to_string)
        .collect();
    let mut out = items;
    for t in tails {
        let all: Vec<String> = SIDES.iter().map(|s| format!("{s}{t}")).collect();
        if all.iter().all(|a| out.contains(a)) {
            out.retain(|x| !all.contains(x));
            out.push(format!("all{t}"));
        }
    }
    out
}

/// A long decimal (a tint such as 0.79998168889431442) to three places.
fn short(v: &str) -> String {
    match v.parse::<f64>() {
        Ok(n) if v.contains('.') && v.len() > 6 => {
            let s = format!("{n:.3}");
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        }
        _ => v.to_string(),
    }
}

/// The `set_style` fields that [`StyleBook::summary`] printed, as the change
/// the op would make.
fn change_of(m: &serde_json::Map<String, Value>) -> StyleChange {
    let s = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
    let b = |k: &str| m.get(k).and_then(Value::as_bool);
    StyleChange {
        bold: b("bold"),
        italic: b("italic"),
        underline: s("underline").map(Some),
        strike: b("strike"),
        font_name: s("font_name"),
        font_size: m.get("font_size").and_then(Value::as_f64),
        font_color: s("font_color"),
        fill: s("fill").map(Some),
        number_format: s("number_format"),
        horizontal: s("horizontal"),
        vertical: s("vertical"),
        wrap: b("wrap"),
        border: s("border"),
        locked: b("locked"),
        hidden: b("hidden"),
    }
}

/// The start tag of a childless element as an empty-element tag.
fn empty_tag(raw: &str) -> Option<String> {
    let doc = Doc::parse(raw, "xf").ok()?;
    let root = doc.root()?;
    let t = doc.raw(root);
    Some(if doc.evs[root].kind == K::Empty {
        t.to_string()
    } else {
        format!("{}/>", t.trim_end_matches('>').trim_end())
    })
}

fn child_raw(raw: &str, local: &str) -> Option<String> {
    let doc = Doc::parse(raw, "font").ok()?;
    let root = doc.root()?;
    doc.child(root, local).map(|c| {
        let (a, b) = doc.span(c);
        raw[a..b].to_string()
    })
}

fn font_summary(raw: &str) -> Value {
    let mut v = json!({});
    let flag = |n: &str| {
        child_raw(raw, n).map(|t| {
            crate::xml::get_attr(&t, "val")
                .map(|x| !(x == "0" || x == "false" || x == "none"))
                .unwrap_or(true)
        })
    };
    if flag("b") == Some(true) {
        v["bold"] = json!(true);
    }
    if flag("i") == Some(true) {
        v["italic"] = json!(true);
    }
    if let Some(c) = child_raw(raw, "color").and_then(|t| crate::xml::get_attr(&t, "rgb")) {
        v["color"] = json!(c);
    }
    v
}

fn fill_color(raw: &str) -> Option<String> {
    let doc = Doc::parse(raw, "fill").ok()?;
    let pf = doc.find_first("patternFill")?;
    if doc.attr(pf, "patternType").as_deref() != Some("solid") {
        return None;
    }
    let fg = doc.child(pf, "fgColor")?;
    doc.attr(fg, "rgb")
        .or_else(|| doc.attr(fg, "theme").map(|t| format!("theme:{t}")))
        .or_else(|| doc.attr(fg, "indexed").map(|t| format!("indexed:{t}")))
}

/// A font element with the requested changes; unknown children are kept.
fn edit_font(cur: &str, p: &str, ch: &StyleChange) -> String {
    // children of the current font, by local name, in order
    let mut kids: Vec<(String, String)> = vec![];
    if let Ok(doc) = Doc::parse(cur, "font") {
        if let Some(root) = doc.root() {
            for c in doc.children(root) {
                let (a, b) = doc.span(c);
                kids.push((doc.local(c).to_string(), cur[a..b].to_string()));
            }
        }
    }
    let mut set = |name: &str, v: Option<String>| {
        let pos = kids.iter().position(|(n, _)| n == name);
        match (pos, v) {
            (Some(i), Some(x)) => kids[i].1 = x,
            (None, Some(x)) => kids.push((name.to_string(), x)),
            (Some(i), None) => {
                kids.remove(i);
            }
            (None, None) => {}
        }
    };
    let flag = |on: bool, n: &str| if on { Some(format!("<{p}{n}/>")) } else { None };
    if let Some(b) = ch.bold {
        set("b", flag(b, "b"));
    }
    if let Some(i) = ch.italic {
        set("i", flag(i, "i"));
    }
    if let Some(s) = ch.strike {
        set("strike", flag(s, "strike"));
    }
    if let Some(u) = &ch.underline {
        set(
            "u",
            u.as_ref().map(|k| {
                if k == "single" {
                    format!("<{p}u/>")
                } else {
                    format!("<{p}u val=\"{}\"/>", esc_attr(k))
                }
            }),
        );
    }
    if let Some(sz) = ch.font_size {
        set(
            "sz",
            Some(format!("<{p}sz val=\"{}\"/>", crate::model::fmt_num(sz))),
        );
    }
    if let Some(c) = &ch.font_color {
        set("color", Some(format!("<{p}color rgb=\"{c}\"/>")));
    }
    if let Some(n) = &ch.font_name {
        set("name", Some(format!("<{p}name val=\"{}\"/>", esc_attr(n))));
    }
    // CT_Font is an unordered choice; keep Excel's usual order anyway
    const ORDER: &[&str] = &[
        "b",
        "i",
        "strike",
        "condense",
        "extend",
        "outline",
        "shadow",
        "u",
        "vertAlign",
        "sz",
        "color",
        "name",
        "family",
        "charset",
        "scheme",
    ];
    kids.sort_by_key(|(n, _)| ORDER.iter().position(|o| o == n).unwrap_or(ORDER.len()));
    let body: String = kids.into_iter().map(|(_, r)| r).collect();
    format!("<{p}font>{body}</{p}font>")
}

/// Normalize a colour like "#ff0000", "FF0000" or "80FF0000" to ARGB.
pub fn parse_color(s: &str) -> Option<String> {
    let h = s.trim().trim_start_matches('#');
    if !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match h.len() {
        6 => Some(format!("FF{}", h.to_ascii_uppercase())),
        8 => Some(h.to_ascii_uppercase()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ST: &str = r#"<styleSheet xmlns="m"><numFmts count="1"><numFmt numFmtId="164" formatCode="$#,##0"/></numFmts><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/></cellXfs><extLst><ext uri="x"/></extLst></styleSheet>"#;

    #[test]
    fn appends_without_reordering() {
        let mut b = StyleBook::parse(ST, "s").unwrap();
        assert!(b.finish().is_none());
        let base = b.xf(1);
        let ch = StyleChange {
            bold: Some(true),
            number_format: Some("0.00%".into()),
            ..Default::default()
        };
        let x = b.apply_change(&base, &ch);
        let i = b.intern_xf(x.clone());
        assert_eq!(i, 2);
        assert_eq!(b.intern_xf(x), 2, "identical xf is reused");
        let out = b.finish().unwrap();
        assert!(out.contains(r#"<fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts>"#), "{out}");
        assert!(out.contains(r#"<cellXfs count="3">"#), "{out}");
        assert!(out.contains(r#"<xf numFmtId="10" fontId="1" fillId="0" borderId="0" xfId="0" applyNumberFormat="1" applyFont="1"/></cellXfs>"#), "{out}");
        // everything before the first change is untouched
        assert!(out.starts_with(&ST[..ST.find("<fonts").unwrap()]));
        assert!(out.ends_with("<extLst><ext uri=\"x\"/></extLst></styleSheet>"));
        // new custom code gets id 165
        let mut b = StyleBook::parse(ST, "s").unwrap();
        let x = b.apply_change(
            &b.xf(0),
            &StyleChange {
                number_format: Some("0.0x".into()),
                ..Default::default()
            },
        );
        b.intern_xf(x);
        let out = b.finish().unwrap();
        assert!(out.contains(r#"<numFmts count="2"><numFmt numFmtId="164" formatCode="$#,##0"/><numFmt numFmtId="165" formatCode="0.0x"/></numFmts>"#), "{out}");
    }

    #[test]
    fn merge_and_describe() {
        let b = StyleBook::parse(ST, "s").unwrap();
        let m = b.merge(&b.xf(0), &b.xf(1), &["number_format"]);
        assert_eq!(m.id("numFmtId"), 164);
        assert_eq!(b.describe(1)["number_format"], "$#,##0");
        assert_eq!(parse_color("#ff0000").as_deref(), Some("FFFF0000"));
        assert_eq!(parse_color("red"), None);
    }

    #[test]
    fn creates_missing_containers_in_schema_order() {
        let st = r#"<x:styleSheet xmlns:x="m"><x:fonts count="1"><x:font/></x:fonts><x:cellXfs count="1"><x:xf numFmtId="0"/></x:cellXfs></x:styleSheet>"#;
        let mut b = StyleBook::parse(st, "s").unwrap();
        let x = b.apply_change(
            &b.xf(0),
            &StyleChange {
                fill: Some(Some("FFFFFF00".into())),
                number_format: Some("0.0x".into()),
                ..Default::default()
            },
        );
        b.intern_xf(x);
        let out = b.finish().unwrap();
        assert!(out.starts_with(r#"<x:styleSheet xmlns:x="m"><x:numFmts count="1"><x:numFmt numFmtId="164" formatCode="0.0x"/></x:numFmts><x:fonts"#), "{out}");
        assert!(out.contains(r#"</x:fonts><x:fills count="1"><x:fill><x:patternFill patternType="solid"><x:fgColor rgb="FFFFFF00"/><x:bgColor indexed="64"/></x:patternFill></x:fill></x:fills><x:cellXfs count="2">"#), "{out}");
        lumeo_core::xml::check_well_formed(&out).unwrap();
    }
}
