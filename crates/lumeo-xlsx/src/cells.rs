//! Cell-level patches applied to a worksheet part in one streaming pass.
//! Only the `<c>` elements being changed (and rows that need new cells) are
//! re-emitted; everything else is copied byte for byte.

use crate::addr::{cell_name, Rect};
use crate::model::{fmt_num, Val};
use crate::xml::{esc_text, get_attr, open_of_empty, remove_attr, set_attr, Doc, Splicer, K};
use lumeo_core::{Refusal, RefusalKind, Result};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub enum NewVal {
    Num(f64),
    Str(String),
    Bool(bool),
    Formula(String),
    Empty,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Patch {
    Write {
        val: NewVal,
        style: Option<u32>,
    },
    /// Drop the cached `<v>` of a formula cell.
    ClearCache,
    /// Write a cached value for a formula cell.
    SetCache(Val),
    /// Turn a shared-formula member into an explicit formula (keeps its cache).
    Explicit(String),
    /// Set the cell's style index (`s`), keeping its content byte for byte.
    /// Creates an empty styled cell when the cell does not exist yet.
    Style(u32),
}

fn has_t_space(s: &str) -> bool {
    s.starts_with(char::is_whitespace) || s.ends_with(char::is_whitespace) || s.contains('\n')
}

fn content_for(p: &str, val: &NewVal) -> (Option<&'static str>, String) {
    match val {
        NewVal::Num(n) => (None, format!("<{p}v>{}</{p}v>", fmt_num(*n))),
        NewVal::Str(s) => {
            let sp = if has_t_space(s) {
                " xml:space=\"preserve\""
            } else {
                ""
            };
            (
                Some("inlineStr"),
                format!("<{p}is><{p}t{sp}>{}</{p}t></{p}is>", esc_text(s)),
            )
        }
        NewVal::Bool(b) => (
            Some("b"),
            format!("<{p}v>{}</{p}v>", if *b { 1 } else { 0 }),
        ),
        NewVal::Formula(f) => (None, format!("<{p}f>{}</{p}f>", esc_text(f))),
        NewVal::Empty => (None, String::new()),
    }
}

fn build_cell(
    p: &str,
    base_tag: Option<&str>,
    r: u32,
    c: u32,
    val: &NewVal,
    style: Option<u32>,
) -> String {
    let mut tag = match base_tag {
        Some(t) => {
            if t.ends_with("/>") {
                open_of_empty(t)
            } else {
                t.to_string()
            }
        }
        None => format!("<{p}c r=\"{}\">", cell_name(r, c)),
    };
    for a in ["t", "cm", "vm"] {
        tag = remove_attr(&tag, a);
    }
    tag = set_attr(&tag, "r", &cell_name(r, c));
    if let Some(s) = style {
        if s == 0 {
            tag = remove_attr(&tag, "s");
        } else {
            tag = set_attr(&tag, "s", &s.to_string());
        }
    }
    let (t, content) = content_for(p, val);
    if let Some(t) = t {
        tag = set_attr(&tag, "t", t);
    }
    if content.is_empty() {
        let open = tag.trim_end_matches('>');
        return format!("{}/>", open.trim_end());
    }
    format!("{tag}{content}</{p}c>")
}

fn cache_content(p: &str, v: &Val) -> (Option<&'static str>, String) {
    match v {
        Val::Num(n) => (None, format!("<{p}v>{}</{p}v>", fmt_num(*n))),
        Val::Str(s) => (Some("str"), format!("<{p}v>{}</{p}v>", esc_text(s))),
        Val::Bool(b) => (
            Some("b"),
            format!("<{p}v>{}</{p}v>", if *b { 1 } else { 0 }),
        ),
        Val::Err(e) => (Some("e"), format!("<{p}v>{}</{p}v>", esc_text(e))),
        Val::Empty => (None, String::new()),
    }
}

/// Re-emit an existing cell element with a patch applied.
fn patch_existing(doc: &Doc, ci: usize, p: &str, r: u32, c: u32, patch: &Patch) -> String {
    let src = doc.src;
    let raw_tag = doc.raw(ci);
    match patch {
        Patch::Write { val, style } => {
            let style = style.or_else(|| get_attr(raw_tag, "s").and_then(|s| s.parse().ok()));
            build_cell(p, Some(raw_tag), r, c, val, style)
        }
        Patch::Style(s) => {
            let mut tag = if *s == 0 {
                remove_attr(raw_tag, "s")
            } else {
                set_attr(raw_tag, "s", &s.to_string())
            };
            if get_attr(&tag, "r").is_none() {
                tag = set_attr(&tag, "r", &cell_name(r, c));
            }
            let (_, end) = doc.span(ci);
            format!("{tag}{}", &src[doc.evs[ci].end..end])
        }
        Patch::ClearCache | Patch::SetCache(_) | Patch::Explicit(_) => {
            if doc.evs[ci].kind != K::Start {
                return raw_tag.to_string();
            }
            let mut tag = raw_tag.to_string();
            let mut body = String::new();
            let e = &doc.evs[ci];
            let mut j = ci + 1;
            let mut cursor = e.end;
            let mut after_f: Option<usize> = None;
            while j < e.close {
                let ev = &doc.evs[j];
                if ev.is_open() {
                    let local = doc.local(j);
                    let (a, b) = doc.span(j);
                    body.push_str(&src[cursor..a]);
                    match (local, patch) {
                        ("v", Patch::ClearCache) | ("v", Patch::SetCache(_)) => {}
                        ("f", Patch::Explicit(text)) => {
                            let mut ftag = doc.raw(j).to_string();
                            if ftag.ends_with("/>") {
                                ftag = open_of_empty(&ftag);
                            }
                            for a in ["t", "ref", "si"] {
                                ftag = remove_attr(&ftag, a);
                            }
                            let fname = doc.name(j);
                            body.push_str(&format!("{ftag}{}</{fname}>", esc_text(text)));
                            after_f = Some(body.len());
                        }
                        _ => {
                            body.push_str(&src[a..b]);
                            if local == "f" {
                                after_f = Some(body.len());
                            }
                        }
                    }
                    cursor = b;
                    j = ev.close + 1;
                } else {
                    j += 1;
                }
            }
            body.push_str(&src[cursor..doc.evs[e.close].start]);
            match patch {
                Patch::ClearCache => {
                    tag = remove_attr(&tag, "t");
                }
                Patch::SetCache(v) => {
                    tag = remove_attr(&tag, "t");
                    let (t, content) = cache_content(p, v);
                    if let Some(t) = t {
                        tag = set_attr(&tag, "t", t);
                    }
                    let at = after_f.unwrap_or(body.len());
                    body.insert_str(at, &content);
                }
                _ => {}
            }
            format!("{tag}{body}{}", doc.raw(e.close))
        }
    }
}

/// Apply patches to a worksheet XML. Returns the new XML.
pub fn patch_sheet(xml: &str, part: &str, patches: &BTreeMap<(u32, u32), Patch>) -> Result<String> {
    patch_sheet_rows(xml, part, patches, &BTreeMap::new())
}

/// Row attributes to set on `<row>` elements (e.g. `ht`, `customHeight`, `s`,
/// `customFormat`), by row number. Rows that do not exist are created.
pub type RowAttrs = BTreeMap<u32, Vec<(String, String)>>;

/// [`patch_sheet`] plus attributes on whole rows.
pub fn patch_sheet_rows(
    xml: &str,
    part: &str,
    patches: &BTreeMap<(u32, u32), Patch>,
    row_attrs: &RowAttrs,
) -> Result<String> {
    if patches.is_empty() && row_attrs.is_empty() {
        return Ok(xml.to_string());
    }
    let doc = Doc::parse(xml, part)?;
    let sd = doc.find_first("sheetData").ok_or_else(|| {
        Refusal::new(
            RefusalKind::UnsupportedStructure,
            "worksheet has no sheetData element",
        )
        .at(part)
    })?;
    let p = doc.prefix(sd).to_string();
    let mut sp = Splicer::new(xml);

    // dimension
    let written: Vec<(u32, u32)> = patches
        .iter()
        .filter(|(_, v)| matches!(v, Patch::Write { val, .. } if *val != NewVal::Empty))
        .map(|(k, _)| *k)
        .collect();
    if let Some(di) = doc.find_first("dimension") {
        if !written.is_empty() {
            let old = doc.attr(di, "ref").and_then(|r| Rect::parse(&r));
            let mut u = old;
            for &(r, c) in &written {
                let x = Rect::cell(r, c);
                u = Some(match u {
                    Some(a) => a.union(&x),
                    None => x,
                });
            }
            if u != old {
                if let Some(u) = u {
                    let (a, b) = (doc.evs[di].start, doc.evs[di].end);
                    sp.replace(a, b, &set_attr(doc.raw(di), "ref", &u.a1()));
                }
            }
        }
    }

    // group patches by row
    let mut by_row: BTreeMap<u32, BTreeMap<u32, &Patch>> = BTreeMap::new();
    for (&(r, c), pt) in patches {
        by_row.entry(r).or_default().insert(c, pt);
    }
    for &r in row_attrs.keys() {
        by_row.entry(r).or_default();
    }
    let with_row_attrs = |tag: &str, r: u32| -> String {
        let mut t = tag.to_string();
        for (k, v) in row_attrs.get(&r).map(|v| v.as_slice()).unwrap_or(&[]) {
            t = set_attr(&t, k, v);
        }
        t
    };
    let new_cell = |r: u32, c: u32, pt: &Patch| -> Option<String> {
        match pt {
            Patch::Write { val, style } => {
                if *val == NewVal::Empty && style.is_none() {
                    None
                } else {
                    Some(build_cell(&p, None, r, c, val, *style))
                }
            }
            Patch::Style(s) if *s != 0 => {
                Some(format!("<{p}c r=\"{}\" s=\"{s}\"/>", cell_name(r, c)))
            }
            _ => None,
        }
    };
    let new_row = |r: u32, cells: &BTreeMap<u32, &Patch>| -> String {
        let body: String = cells
            .iter()
            .filter_map(|(&c, pt)| new_cell(r, c, pt))
            .collect();
        let has_attrs = row_attrs.get(&r).is_some_and(|a| !a.is_empty());
        if body.is_empty() && !has_attrs {
            String::new()
        } else {
            let open = with_row_attrs(&format!("<{p}row r=\"{r}\">"), r);
            if body.is_empty() {
                format!("{}/>", open.trim_end_matches('>'))
            } else {
                format!("{open}{body}</{p}row>")
            }
        }
    };

    if doc.evs[sd].kind == K::Empty {
        let rows: String = by_row.iter().map(|(&r, cells)| new_row(r, cells)).collect();
        let name = doc.name(sd);
        let open = open_of_empty(doc.raw(sd));
        sp.replace(
            doc.evs[sd].start,
            doc.evs[sd].end,
            &format!("{open}{rows}</{name}>"),
        );
        return Ok(sp.finish());
    }

    let mut pending = by_row.into_iter().peekable();
    let mut row_n: u32 = 0;
    for ri in doc.children(sd) {
        if doc.local(ri) != "row" {
            continue;
        }
        row_n = doc
            .attr(ri, "r")
            .and_then(|v| v.parse().ok())
            .unwrap_or(row_n + 1);
        // rows that do not exist yet and come before this one
        while let Some((r, _)) = pending.peek() {
            if *r >= row_n {
                break;
            }
            let (r, cells) = pending.next().unwrap();
            sp.insert(doc.evs[ri].start, &new_row(r, &cells));
        }
        let this = match pending.peek() {
            Some((r, _)) if *r == row_n => pending.next().unwrap().1,
            _ => continue,
        };
        let row_has_r = doc.attr(ri, "r").is_some();
        let (ra, _) = doc.span(ri);
        let _ = ra;
        if doc.evs[ri].kind == K::Empty {
            let body: String = this
                .iter()
                .filter_map(|(&c, pt)| new_cell(row_n, c, pt))
                .collect();
            let mut open = with_row_attrs(doc.raw(ri), row_n);
            if !row_has_r {
                open = set_attr(&open, "r", &row_n.to_string());
            }
            let rep = if body.is_empty() {
                open
            } else {
                let name = doc.name(ri);
                format!("{}{body}</{name}>", open_of_empty(&open))
            };
            sp.replace(doc.evs[ri].start, doc.evs[ri].end, &rep);
            continue;
        }
        let mut row_tag = with_row_attrs(doc.raw(ri), row_n);
        if !row_has_r {
            row_tag = set_attr(&row_tag, "r", &row_n.to_string());
        }
        if row_tag != doc.raw(ri) {
            sp.replace(doc.evs[ri].start, doc.evs[ri].end, &row_tag);
        }
        let mut todo = this.into_iter().peekable();
        let mut col_n: u32 = 0;
        let cells = doc.children(ri);
        for ci in cells {
            if doc.local(ci) != "c" {
                continue;
            }
            let explicit = doc.attr(ci, "r").and_then(|v| crate::addr::parse_cell(&v));
            let cc = explicit.map(|x| x.1).unwrap_or(col_n + 1);
            col_n = cc;
            while let Some((c, _)) = todo.peek() {
                if *c >= cc {
                    break;
                }
                let (c, pt) = todo.next().unwrap();
                if let Some(s) = new_cell(row_n, c, pt) {
                    sp.insert(doc.evs[ci].start, &s);
                }
            }
            let (a, b) = doc.span(ci);
            match todo.peek() {
                Some((c, _)) if *c == cc => {
                    let (_, pt) = todo.next().unwrap();
                    sp.replace(a, b, &patch_existing(&doc, ci, &p, row_n, cc, pt));
                }
                _ => {
                    if explicit.is_none() {
                        // make positions explicit in a row we are editing
                        sp.replace(
                            doc.evs[ci].start,
                            doc.evs[ci].end,
                            &set_attr(doc.raw(ci), "r", &cell_name(row_n, cc)),
                        );
                    }
                }
            }
        }
        let end_at = doc.evs[doc.evs[ri].close].start;
        let rest: String = todo.filter_map(|(c, pt)| new_cell(row_n, c, pt)).collect();
        sp.insert(end_at, &rest);
    }
    let end_sd = doc.evs[doc.evs[sd].close].start;
    let rest: String = pending.map(|(r, cells)| new_row(r, &cells)).collect();
    sp.insert(end_sd, &rest);
    Ok(sp.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_clears() {
        let x = r#"<worksheet><dimension ref="A1:B2"/><sheetData><row r="1"><c r="A1" s="2"><v>1</v></c><c r="B1"><f>A1*2</f><v>2</v></c></row><row r="3"/></sheetData><extLst><x/></extLst></worksheet>"#;
        let mut p = BTreeMap::new();
        p.insert(
            (1, 1),
            Patch::Write {
                val: NewVal::Num(5.0),
                style: None,
            },
        );
        p.insert((1, 2), Patch::ClearCache);
        p.insert(
            (2, 3),
            Patch::Write {
                val: NewVal::Str("hi".into()),
                style: None,
            },
        );
        p.insert(
            (3, 1),
            Patch::Write {
                val: NewVal::Bool(true),
                style: None,
            },
        );
        p.insert(
            (5, 1),
            Patch::Write {
                val: NewVal::Formula("A1&\"<\"".into()),
                style: None,
            },
        );
        let out = patch_sheet(x, "s", &p).unwrap();
        assert_eq!(
            out,
            r#"<worksheet><dimension ref="A1:C5"/><sheetData><row r="1"><c r="A1" s="2"><v>5</v></c><c r="B1"><f>A1*2</f></c></row><row r="2"><c r="C2" t="inlineStr"><is><t>hi</t></is></c></row><row r="3"><c r="A3" t="b"><v>1</v></c></row><row r="5"><c r="A5"><f>A1&amp;"&lt;"</f></c></row></sheetData><extLst><x/></extLst></worksheet>"#
        );
        let mut p = BTreeMap::new();
        p.insert((1, 2), Patch::SetCache(Val::Str("x".into())));
        let out = patch_sheet(x, "s", &p).unwrap();
        assert!(
            out.contains(r#"<c r="B1" t="str"><f>A1*2</f><v>x</v></c>"#),
            "{out}"
        );
    }
}
