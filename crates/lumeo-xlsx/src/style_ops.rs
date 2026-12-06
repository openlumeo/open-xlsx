//! Minimal cell formatting for authoring workbooks: `set_number_format` and
//! `set_font` (bold / italic).
//!
//! Kept in its own module on purpose: a fuller formatting engine
//! (`copy_format`, `set_style`, ...) can replace this file wholesale. New
//! style records are interned: an existing font / xf / numFmt that already
//! says the same thing is reused, so repeating an op adds nothing.

use crate::addr::{qcell, qualified, Rect};
use crate::blank::NUMBER_FORMAT_PRESETS;
use crate::cells::Patch;
use crate::model::builtin_format;
use crate::target::resolve;
use crate::xml::{attr_list, esc_attr, open_of_empty, set_attr, Doc, Splicer, K};
use crate::XlsxEngine;
use lumeo_core::{Cause, FixOption, ItemChange, Receipt, Refusal, RefusalKind, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Most cells one formatting op may touch (empty cells are created styled).
pub(crate) const MAX_FORMAT_CELLS: u64 = 20_000;

/// Builtin number formats that mean the same in every locale (5-8 and
/// 14-22, 37-44 depend on the regional settings, so they are never reused
/// for a code given as text).
const STABLE_BUILTINS: &[u32] = &[0, 1, 2, 3, 4, 9, 10, 11, 12, 13, 49];

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum XfChange<'a> {
    // Number formats go through format_ops (set_number_format); kept for the
    // shared interning tests below.
    #[cfg_attr(not(test), allow(dead_code))]
    NumFmt(&'a str),
    Font {
        bold: Option<bool>,
        italic: Option<bool>,
    },
}

fn invalid(why: impl Into<String>) -> Refusal {
    Refusal::new(RefusalKind::InvalidOp, why)
}

fn with(base: &Value, key: &str, v: Value) -> Value {
    let mut o = base.clone();
    o[key] = v;
    o
}

/// Resolve a preset name or validate a raw format code.
/// `set_number_format` op with a preset name (e.g. "currency0") replaced by its
/// format code; other ops and plain codes pass through unchanged.
pub(crate) fn resolve_number_format_preset(op: &Value) -> Result<Value> {
    match op.get("format").and_then(|f| f.as_str()) {
        Some(raw) => Ok(with(op, "format", json!(format_code(raw, op)?))),
        None => Ok(op.clone()),
    }
}

pub(crate) fn format_code(raw: &str, op: &Value) -> Result<String> {
    let t = raw.trim();
    if let Some((_, code)) = NUMBER_FORMAT_PRESETS
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(t))
    {
        return Ok(code.to_string());
    }
    let presets: Vec<&str> = NUMBER_FORMAT_PRESETS.iter().map(|p| p.0).collect();
    let mut problem = None;
    if t.is_empty() {
        problem = Some("the number format is empty".to_string());
    } else if raw.chars().count() > 255 {
        problem = Some("number format codes are limited to 255 characters".into());
    } else if raw.matches('"').count() % 2 == 1 {
        problem = Some(format!("'{raw}' has an unclosed quote"));
    } else if raw.matches(';').count() > 3 {
        problem = Some(format!("'{raw}' has more than 4 sections"));
    } else if raw.chars().any(|c| c.is_control()) {
        problem = Some("number formats cannot contain control characters".into());
    }
    if let Some(p) = problem {
        let mut r = invalid(format!(
            "{p}. Use a preset ({}) or an Excel format code like \"$\"#,##0.00",
            presets.join(", ")
        ))
        .at("format");
        for name in ["currency", "percent", "integer"] {
            r.options.push(FixOption::ops(
                format!("Use the '{name}' preset"),
                vec![with(op, "format", json!(name))],
            ));
        }
        return Err(r);
    }
    Ok(raw.to_string())
}

fn children_named(doc: &Doc, parent: usize, local: &str) -> Vec<usize> {
    doc.children(parent)
        .into_iter()
        .filter(|&c| doc.local(c) == local)
        .collect()
}

fn element_text<'a>(doc: &Doc<'a>, i: usize) -> &'a str {
    let (a, b) = doc.span(i);
    &doc.src[a..b]
}

/// Attributes and inner XML of an xf, for "same record" comparison.
fn xf_key(xml: &str) -> (Vec<(String, String)>, String) {
    let end = xml.find('>').map(|i| i + 1).unwrap_or(xml.len());
    let tag = &xml[..end];
    let mut attrs = attr_list(tag);
    attrs.sort();
    let inner = if tag.ends_with("/>") {
        String::new()
    } else {
        let close = xml.rfind("</").unwrap_or(xml.len());
        xml[end..close].to_string()
    };
    (attrs, inner)
}

fn font_with(font: &str, p: &str, bold: Option<bool>, italic: Option<bool>) -> String {
    let doc = match Doc::parse(font, "font") {
        Ok(d) => d,
        Err(_) => return font.to_string(),
    };
    let Some(root) = doc.root() else {
        return font.to_string();
    };
    let mut kids: Vec<(String, String)> = doc
        .children(root)
        .into_iter()
        .map(|c| (doc.local(c).to_string(), element_text(&doc, c).to_string()))
        .collect();
    let on = |raw: &str| {
        !matches!(
            crate::xml::get_attr(raw, "val").as_deref(),
            Some("0") | Some("false")
        )
    };
    let has_b = kids.iter().any(|(n, r)| n == "b" && on(r));
    let has_i = kids.iter().any(|(n, r)| n == "i" && on(r));
    let want_b = bold.unwrap_or(has_b);
    let want_i = italic.unwrap_or(has_i);
    kids.retain(|(n, _)| n != "b" && n != "i");
    let mut lead = String::new();
    if want_b {
        lead.push_str(&format!("<{p}b/>"));
    }
    if want_i {
        lead.push_str(&format!("<{p}i/>"));
    }
    let open = if doc.evs[root].kind == K::Empty {
        open_of_empty(doc.raw(root))
    } else {
        doc.raw(root).to_string()
    };
    let name = doc.name(root);
    let body: String = kids.into_iter().map(|(_, r)| r).collect();
    format!("{open}{lead}{body}</{name}>")
}

/// Add (or find) the xf records for `bases` with `change` applied. Returns
/// the new styles XML (None when nothing had to be added) and base -> new xf.
pub(crate) fn intern_xfs(
    xml: &str,
    part: &str,
    bases: &BTreeSet<u32>,
    change: XfChange,
) -> Result<(Option<String>, BTreeMap<u32, u32>)> {
    let doc = Doc::parse(xml, part)?;
    let root = doc.root().ok_or_else(|| {
        Refusal::new(RefusalKind::CorruptPart, "styles part has no root element").at(part)
    })?;
    let p = doc.prefix(root).to_string();
    let cx = doc.child(root, "cellXfs").ok_or_else(|| {
        Refusal::new(
            RefusalKind::UnsupportedStructure,
            "the styles part has no cellXfs list, so cell formats cannot be added",
        )
        .at(part)
    })?;
    let mut xfs: Vec<String> = children_named(&doc, cx, "xf")
        .into_iter()
        .map(|i| element_text(&doc, i).to_string())
        .collect();
    let n_xfs = xfs.len();
    if n_xfs == 0 {
        return Err(Refusal::new(
            RefusalKind::UnsupportedStructure,
            "the styles part has an empty cellXfs list",
        )
        .at(part));
    }

    // number format id
    let numfmts = doc.child(root, "numFmts");
    let mut new_numfmt: Option<(u32, String)> = None;
    let mut numfmt_id = 0u32;
    if let XfChange::NumFmt(code) = change {
        let existing: Vec<(u32, String)> = numfmts
            .map(|nf| {
                children_named(&doc, nf, "numFmt")
                    .into_iter()
                    .filter_map(|i| {
                        Some((
                            doc.attr(i, "numFmtId")?.parse().ok()?,
                            doc.attr(i, "formatCode")?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(id) = STABLE_BUILTINS
            .iter()
            .find(|&&id| builtin_format(id) == Some(code))
        {
            numfmt_id = *id;
        } else if code.eq_ignore_ascii_case("general") {
            numfmt_id = 0;
        } else if let Some((id, _)) = existing.iter().find(|(_, c)| c == code) {
            numfmt_id = *id;
        } else {
            let id = existing
                .iter()
                .map(|(i, _)| *i)
                .max()
                .unwrap_or(163)
                .max(163)
                + 1;
            numfmt_id = id;
            new_numfmt = Some((id, code.to_string()));
        }
    }

    // fonts
    let fonts_el = doc.child(root, "fonts");
    let mut fonts: Vec<String> = fonts_el
        .map(|f| {
            children_named(&doc, f, "font")
                .into_iter()
                .map(|i| element_text(&doc, i).to_string())
                .collect()
        })
        .unwrap_or_default();
    let n_fonts = fonts.len();

    let mut map = BTreeMap::new();
    for &base in bases {
        let b = if (base as usize) < n_xfs { base } else { 0 };
        let src = xfs[b as usize].clone();
        let end = src.find('>').map(|i| i + 1).unwrap_or(src.len());
        let mut tag = src[..end].to_string();
        let rest = src[end..].to_string();
        match change {
            XfChange::NumFmt(_) => {
                tag = set_attr(&tag, "numFmtId", &numfmt_id.to_string());
                tag = set_attr(&tag, "applyNumberFormat", "1");
            }
            XfChange::Font { bold, italic } => {
                let fid: usize = crate::xml::get_attr(&tag, "fontId")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let base_font = fonts
                    .get(fid)
                    .cloned()
                    .unwrap_or_else(|| format!("<{p}font/>"));
                let nf = font_with(&base_font, &p, bold, italic);
                let new_id = match fonts.iter().position(|f| *f == nf) {
                    Some(i) => i,
                    None => {
                        if fonts_el.is_none() {
                            return Err(Refusal::new(
                                RefusalKind::UnsupportedStructure,
                                "the styles part has no fonts list",
                            )
                            .at(part));
                        }
                        fonts.push(nf);
                        fonts.len() - 1
                    }
                };
                tag = set_attr(&tag, "fontId", &new_id.to_string());
                tag = set_attr(&tag, "applyFont", "1");
            }
        }
        let cand = format!("{tag}{rest}");
        let key = xf_key(&cand);
        let idx = match xfs.iter().position(|x| xf_key(x) == key) {
            Some(i) => i,
            None => {
                xfs.push(cand);
                xfs.len() - 1
            }
        };
        map.insert(base, idx as u32);
    }

    if new_numfmt.is_none() && fonts.len() == n_fonts && xfs.len() == n_xfs {
        return Ok((None, map));
    }
    let mut sp = Splicer::new(xml);
    // Edits in document order: numFmts (first child), fonts, cellXfs.
    if let Some((id, code)) = &new_numfmt {
        let entry = format!(
            r#"<{p}numFmt numFmtId="{id}" formatCode="{}"/>"#,
            esc_attr(code)
        );
        match numfmts {
            Some(nf) => {
                let count = children_named(&doc, nf, "numFmt").len() + 1;
                let open = if doc.evs[nf].kind == K::Empty {
                    open_of_empty(doc.raw(nf))
                } else {
                    doc.raw(nf).to_string()
                };
                let open = set_attr(&open, "count", &count.to_string());
                if doc.evs[nf].kind == K::Empty {
                    sp.replace(
                        doc.evs[nf].start,
                        doc.evs[nf].end,
                        &format!("{open}{entry}</{}>", doc.name(nf)),
                    );
                } else {
                    sp.replace(doc.evs[nf].start, doc.evs[nf].end, &open);
                    sp.insert(doc.evs[doc.evs[nf].close].start, &entry);
                }
            }
            None => {
                sp.insert(
                    doc.evs[root].end,
                    &format!(r#"<{p}numFmts count="1">{entry}</{p}numFmts>"#),
                );
            }
        }
    }
    if fonts.len() > n_fonts {
        let f = fonts_el.expect("checked above");
        let open = set_attr(doc.raw(f), "count", &fonts.len().to_string());
        sp.replace(doc.evs[f].start, doc.evs[f].end, &open);
        sp.insert(doc.evs[doc.evs[f].close].start, &fonts[n_fonts..].concat());
    }
    if xfs.len() > n_xfs {
        let open = set_attr(doc.raw(cx), "count", &xfs.len().to_string());
        sp.replace(doc.evs[cx].start, doc.evs[cx].end, &open);
        sp.insert(doc.evs[doc.evs[cx].close].start, &xfs[n_xfs..].concat());
    }
    Ok((Some(sp.finish()), map))
}

impl XlsxEngine {
    /// Restyle every cell of the op's target with `change`.
    pub(crate) fn restyle_target(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
        change: XfChange,
        what: &str,
    ) -> Result<()> {
        let base = op.clone();
        let retarget = move |t: &str| -> Option<FixOption> {
            Some(FixOption::ops(
                format!("Use {t}"),
                vec![with(&base, "target", json!(t))],
            ))
        };
        let res = resolve(&self.wb, &op["target"], &retarget)?;
        let si = res.sheet;
        let sheet = self.wb.sheets[si].name.clone();
        if !self.wb.sheets[si].is_worksheet {
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!("'{sheet}' is a chart sheet, it has no cells"),
            )
            .at(sheet));
        }
        let rect: Rect = if res.whole_sheet {
            match self.wb.data(si).used() {
                Some(u) => u,
                None => {
                    return Err(invalid(format!(
                        "'{sheet}' has no cells yet; target a range such as {}!A1:D10",
                        crate::addr::quote_sheet(&sheet)
                    ))
                    .at(sheet))
                }
            }
        } else {
            res.rect
        };
        if rect.cells() > MAX_FORMAT_CELLS {
            return Err(invalid(format!(
                "{} has {} cells; format at most {MAX_FORMAT_CELLS} cells per op (whole rows and columns are not supported)",
                qualified(&sheet, &rect),
                rect.cells()
            ))
            .at(qualified(&sheet, &rect)));
        }
        let sd = self.wb.sheets[si].data.clone();
        if sd.protection.is_some() && sd.prohibits("formatCells") {
            return Err(Refusal::new(
                RefusalKind::ProtectedContent,
                format!("'{sheet}' is protected and does not allow formatting cells; ask the user to unprotect it"),
            )
            .at(qualified(&sheet, &rect)));
        }
        let styles_part = self.styles_part().ok_or_else(|| {
            Refusal::new(
                RefusalKind::UnsupportedStructure,
                "this workbook has no styles part, so cell formats cannot be added",
            )
        })?;
        let mut bases = BTreeSet::new();
        let mut cells = vec![];
        for r in rect.r1..=rect.r2 {
            for c in rect.c1..=rect.c2 {
                let s = sd.get(r, c).map(|x| x.style).unwrap_or(0);
                bases.insert(s);
                cells.push((r, c, s));
            }
        }
        let xml = self.pkg.part_str(&styles_part)?;
        let (new_xml, map) = intern_xfs(&xml, &styles_part, &bases, change)?;
        if let Some(x) = new_xml {
            self.commit_parts(vec![(styles_part.clone(), x)])?;
        }
        let after_desc = |s: u32, eng: &XlsxEngine| -> Value {
            match change {
                XfChange::NumFmt(_) => json!(eng
                    .wb
                    .styles
                    .format_code(s)
                    .unwrap_or_else(|| "General".into())),
                XfChange::Font { .. } => json!(format!("xf {s}")),
            }
        };
        let mut patches = BTreeMap::new();
        for (r, c, s) in cells {
            let ns = map[&s];
            if ns == s && sd.get(r, c).is_some() {
                continue;
            }
            if ns == 0 && sd.get(r, c).is_none() {
                continue;
            }
            receipt.items.push(ItemChange {
                location: qcell(&sheet, r, c),
                what: what.into(),
                before: Some(after_desc(s, self)),
                after: Some(after_desc(ns, self)),
                cause: Cause::Requested,
                op: Some(idx),
            });
            patches.insert((r, c), Patch::Style(ns));
        }
        let mut by_sheet = BTreeMap::new();
        by_sheet.insert(si, patches);
        self.patch_cells(by_sheet)
    }

    pub(crate) fn op_set_font(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let flag = |k: &str| -> Result<Option<bool>> {
            match &op[k] {
                Value::Null => Ok(None),
                Value::Bool(b) => Ok(Some(*b)),
                _ => Err(invalid(format!("\"{k}\" must be true or false")).at(k.to_string())),
            }
        };
        let bold = flag("bold")?;
        let italic = flag("italic")?;
        if bold.is_none() && italic.is_none() {
            return Err(
                invalid("set_font needs \"bold\" and/or \"italic\"").with_option(FixOption::ops(
                    "Make the cells bold",
                    vec![with(op, "bold", json!(true))],
                )),
            );
        }
        self.restyle_target(op, idx, receipt, XfChange::Font { bold, italic }, "font")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ST: &str = r#"<styleSheet xmlns="m"><fonts count="1"><font><sz val="11"/></font></fonts><cellXfs count="1"><xf numFmtId="0" fontId="0"/></cellXfs></styleSheet>"#;

    #[test]
    fn interns_formats_and_fonts() {
        let bases: BTreeSet<u32> = [0].into_iter().collect();
        let (x, m) = intern_xfs(ST, "s", &bases, XfChange::NumFmt("\"$\"#,##0")).unwrap();
        let x = x.unwrap();
        assert!(x.contains(r#"<numFmts count="1"><numFmt numFmtId="164" formatCode="&quot;$&quot;#,##0"/></numFmts>"#), "{x}");
        assert_eq!(m[&0], 1);
        // same again: nothing new
        let (y, m2) = intern_xfs(&x, "s", &bases, XfChange::NumFmt("\"$\"#,##0")).unwrap();
        assert!(y.is_none());
        assert_eq!(m2[&0], 1);
        // builtin percent reuses id 9
        let (z, _) = intern_xfs(&x, "s", &bases, XfChange::NumFmt("0%")).unwrap();
        assert!(z
            .unwrap()
            .contains(r#"<xf numFmtId="9" fontId="0" applyNumberFormat="1"/>"#));
        let (b, mb) = intern_xfs(
            ST,
            "s",
            &bases,
            XfChange::Font {
                bold: Some(true),
                italic: None,
            },
        )
        .unwrap();
        let b = b.unwrap();
        assert!(b.contains(r#"<fonts count="2"><font><sz val="11"/></font><font><b/><sz val="11"/></font></fonts>"#), "{b}");
        assert_eq!(mb[&0], 1);
    }
}
