//! Pictures in worksheet drawings: listing (outline/read) and `replace_image`.
//!
//! A picture is a `<xdr:pic>` inside a drawing anchor; its bytes live in a
//! media part reached through the drawing's relationship (`r:embed`). Several
//! pictures can share one media part (and even one relationship id), so
//! replacing "the logo at H20" must not change the other pictures: when the
//! media is shared, the target gets a new media part and its own relationship
//! ("isolate"); everything else (anchor, size, crop, other objects) is left
//! byte for byte.

use crate::addr::{cell_name, closest, parse_cell};
use crate::ops::{invalid, with};
use crate::xml::{set_attr, Doc, Splicer};
use crate::XlsxEngine;
use lumeo_core::content_types::{ContentTypes, PART as CT_PART};
use lumeo_core::rels::{part_graph, relationships, rels_part_for};
use lumeo_core::{Cause, FixOption, ItemChange, Package, Receipt, Refusal, RefusalKind, Result};
use serde_json::{json, Value};

const IMAGE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
const ANCHORS: &[&str] = &["twoCellAnchor", "oneCellAnchor", "absoluteAnchor"];

#[derive(Debug, Clone)]
pub struct Picture {
    pub sheet: usize,
    /// Position among the sheet's pictures (0-based, document order).
    pub index: usize,
    pub drawing: String,
    pub name: String,
    pub descr: Option<String>,
    /// (row, col), 1-based, of the anchor's top-left cell.
    pub anchor: Option<(u32, u32)>,
    pub anchor_kind: String,
    /// Extent in EMU when the anchor states one.
    pub size: Option<(i64, i64)>,
    /// Relationship id and the qualified attribute that holds it.
    pub rid: Option<String>,
    pub rid_attr: String,
    pub linked: bool,
    pub media: Option<String>,
    /// Other users of the same media part ("Sheet!name" or a part name).
    pub shared_with: Vec<String>,
    /// Pictures of this drawing using the same relationship id.
    pub rid_uses: usize,
    pub cropped: bool,
    /// Position of the `<pic>` among all `<pic>` elements of its drawing part.
    pub ordinal: usize,
}

impl Picture {
    pub fn anchor_a1(&self) -> Option<String> {
        self.anchor.map(|(r, c)| cell_name(r, c))
    }
    pub fn to_json(&self, sheet_name: &str, full: bool) -> Value {
        let mut o = json!({
            "sheet": sheet_name,
            "index": self.index,
            "name": self.name,
            "anchor": self.anchor_a1(),
            "media": self.media,
            "shared": !self.shared_with.is_empty(),
        });
        if full {
            o["drawing"] = json!(self.drawing);
            o["anchor_kind"] = json!(self.anchor_kind);
            if let Some((cx, cy)) = self.size {
                o["size_emu"] = json!([cx, cy]);
            }
            if let Some(d) = &self.descr {
                o["descr"] = json!(d);
            }
            if !self.shared_with.is_empty() {
                o["shared_with"] = json!(self.shared_with);
            }
            if self.linked {
                o["linked"] = json!(true);
            }
            if self.cropped {
                o["cropped"] = json!(true);
            }
        }
        o
    }
}

fn parse_drawing(
    pkg: &Package,
    sheet: usize,
    drawing: &str,
    first_index: usize,
) -> Result<Vec<Picture>> {
    let xml = pkg.part_str(drawing)?;
    let doc = Doc::parse(&xml, drawing)?;
    let rels = relationships(pkg, drawing).unwrap_or_default();
    let anchors: Vec<usize> = (0..doc.evs.len())
        .filter(|&i| doc.evs[i].is_open() && ANCHORS.contains(&doc.local(i)))
        .collect();
    let mut out = vec![];
    for (ordinal, p) in doc.find_all("pic").into_iter().enumerate() {
        let pos = doc.evs[p].start;
        let anchor = anchors
            .iter()
            .copied()
            .filter(|&a| {
                let (x, y) = doc.span(a);
                pos > x && pos < y
            })
            .max_by_key(|&a| doc.evs[a].start);
        let (cell, kind, size) = match anchor {
            Some(a) => {
                let cell = doc.child(a, "from").and_then(|f| {
                    let r = doc.child(f, "row")?;
                    let c = doc.child(f, "col")?;
                    let r: u32 = doc.text(r).trim().parse().ok()?;
                    let c: u32 = doc.text(c).trim().parse().ok()?;
                    Some((r + 1, c + 1))
                });
                let size = doc.child(a, "ext").and_then(|e| {
                    Some((
                        doc.attr(e, "cx")?.parse().ok()?,
                        doc.attr(e, "cy")?.parse().ok()?,
                    ))
                });
                (cell, doc.local(a).to_string(), size)
            }
            None => (None, String::new(), None),
        };
        let e = &doc.evs[p];
        let mut name = String::new();
        let mut descr = None;
        let mut rid = None;
        let mut rid_attr = String::new();
        let mut linked = false;
        let mut cropped = false;
        for j in p..=e.close {
            if !doc.evs[j].is_open() {
                continue;
            }
            match doc.local(j) {
                "cNvPr" if name.is_empty() => {
                    name = doc.attr(j, "name").unwrap_or_default();
                    descr = doc.attr(j, "descr");
                }
                "blip" if rid.is_none() => {
                    for (k, v) in crate::xml::attr_list(doc.raw(j)) {
                        if k.ends_with(":embed") || k == "embed" {
                            rid = Some(v);
                            rid_attr = k;
                        } else if (k.ends_with(":link") || k == "link") && rid.is_none() {
                            linked = true;
                        }
                    }
                }
                "srcRect" => cropped = true,
                _ => {}
            }
        }
        let media = rid
            .as_ref()
            .and_then(|r| rels.iter().find(|x| &x.id == r))
            .filter(|r| !r.external)
            .and_then(|r| r.target_part.clone())
            .map(|t| pkg.resolve(&t).map(|s| s.to_string()).unwrap_or(t));
        if rid.is_none() {
            linked = linked || doc.find_all("blip").is_empty();
        }
        out.push(Picture {
            sheet,
            index: first_index + out.len(),
            drawing: drawing.to_string(),
            name,
            descr,
            anchor: cell,
            anchor_kind: kind,
            size,
            rid,
            rid_attr,
            linked,
            media,
            shared_with: vec![],
            rid_uses: 0,
            cropped,
            ordinal,
        });
    }
    Ok(out)
}

/// Every picture in every worksheet drawing, with media sharing worked out.
pub fn pictures(e: &XlsxEngine) -> Result<Vec<Picture>> {
    let pkg = &e.pkg;
    let mut out: Vec<Picture> = vec![];
    for (si, s) in e.wb.sheets.iter().enumerate() {
        let mut n = 0;
        for r in &s.rels {
            if r.short_type() != "drawing" || r.external {
                continue;
            }
            let Some(t) = r.target_part.as_ref().filter(|t| pkg.has_part(t)) else {
                continue;
            };
            let pics = parse_drawing(pkg, si, t, n)?;
            n += pics.len();
            out.extend(pics);
        }
    }
    if out.is_empty() {
        return Ok(out);
    }
    // who else points at each media part
    let edges = part_graph(pkg)?;
    let labels: Vec<String> = out
        .iter()
        .map(|p| {
            format!(
                "{}!{}",
                crate::addr::quote_sheet(&e.wb.sheets[p.sheet].name),
                p.name
            )
        })
        .collect();
    for i in 0..out.len() {
        let Some(m) = out[i].media.clone() else {
            continue;
        };
        let mut users = vec![];
        for (j, q) in out.iter().enumerate() {
            if j != i
                && q.media
                    .as_deref()
                    .is_some_and(|x| x.eq_ignore_ascii_case(&m))
            {
                users.push(labels[j].clone());
            }
        }
        for edge in &edges {
            let hits = edge
                .rel
                .target_part
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(&m));
            if hits && !out.iter().any(|q| q.drawing == edge.source) {
                users.push(edge.source.clone());
            }
        }
        out[i].shared_with = users;
        let (d, r) = (out[i].drawing.clone(), out[i].rid.clone());
        out[i].rid_uses = out
            .iter()
            .filter(|q| q.drawing == d && q.rid.is_some() && q.rid == r)
            .count();
    }
    Ok(out)
}

/// (extension, content type) from the file's magic bytes.
pub fn sniff(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("png", "image/png"))
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some(("jpeg", "image/jpeg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("gif", "image/gif"))
    } else {
        None
    }
}

/// Pixel size of a PNG / GIF / JPEG, when the header says.
pub fn pixel_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") && b.len() >= 24 {
        let w = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
        let h = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
        return Some((w, h));
    }
    if (b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a")) && b.len() >= 10 {
        return Some((
            u16::from_le_bytes([b[6], b[7]]) as u32,
            u16::from_le_bytes([b[8], b[9]]) as u32,
        ));
    }
    if b.starts_with(b"\xff\xd8") {
        let mut i = 2;
        while i + 9 < b.len() {
            if b[i] != 0xff {
                i += 1;
                continue;
            }
            let m = b[i + 1];
            if m == 0xd8 || m == 0x01 || (0xd0..=0xd7).contains(&m) || m == 0xff {
                i += if m == 0xff { 1 } else { 2 };
                continue;
            }
            let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
            if matches!(m, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
                let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
                let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
                return Some((w, h));
            }
            i += 2 + len;
        }
    }
    None
}

/// Standard base64 (optionally a `data:...;base64,` URL); whitespace ignored.
pub fn base64_decode(s: &str) -> std::result::Result<Vec<u8>, String> {
    let s = match s.find(";base64,") {
        Some(i) if s.starts_with("data:") => &s[i + 8..],
        _ => s,
    };
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits = 0;
    let mut pad = 0;
    for (i, ch) in s.bytes().enumerate() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                pad += 1;
                continue;
            }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return Err(format!("character {:?} at {i} is not base64", ch as char)),
        };
        if pad > 0 {
            return Err("data continues after '=' padding".into());
        }
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// Relationship target from `source` to `target` (both part names).
fn relative_target(source: &str, target: &str) -> String {
    let from: Vec<&str> = source.split('/').collect();
    let from_dir = &from[..from.len().saturating_sub(1)];
    let to: Vec<&str> = target.split('/').collect();
    let common = from_dir
        .iter()
        .zip(to.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts: Vec<String> = vec!["..".to_string(); from_dir.len() - common];
    parts.extend(to[common..].iter().map(|s| s.to_string()));
    parts.join("/")
}

impl XlsxEngine {
    pub(crate) fn op_replace_image(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let si = self.sheet_param(op)?;
        let sheet = self.wb.sheets[si].name.clone();
        let all = pictures(self)?;
        let pics: Vec<&Picture> = all.iter().filter(|p| p.sheet == si).collect();
        let label = |p: &Picture| -> String {
            match p.anchor_a1() {
                Some(a) => format!("'{}' at {a}", p.name),
                None => format!("'{}'", p.name),
            }
        };
        let options = |cands: &[&Picture]| -> Vec<FixOption> {
            cands
                .iter()
                .take(10)
                .map(|p| {
                    let unique = pics
                        .iter()
                        .filter(|q| q.name.eq_ignore_ascii_case(&p.name))
                        .count()
                        == 1;
                    let v = if unique && !p.name.is_empty() {
                        json!(p.name)
                    } else {
                        json!(p.index)
                    };
                    FixOption::ops(
                        format!("Replace picture {} (index {})", label(p), p.index),
                        vec![with(op, "image", v)],
                    )
                })
                .collect()
        };
        if pics.is_empty() {
            let mut rf = Refusal::new(
                RefusalKind::TargetNotFound,
                format!("'{sheet}' has no pictures"),
            )
            .at(format!("sheet:{sheet}"));
            let mut seen = vec![];
            for p in &all {
                let s = self.wb.sheets[p.sheet].name.clone();
                if !seen.contains(&s) {
                    rf.options.push(FixOption::ops(
                        format!("Use sheet '{s}' (has pictures)"),
                        vec![with(op, "sheet", json!(s))],
                    ));
                    seen.push(s);
                }
            }
            return Err(rf);
        }
        let list = pics.iter().map(|p| label(p)).collect::<Vec<_>>().join(", ");
        let target: &Picture = match &op["image"] {
            Value::Number(n) => {
                let k = n.as_u64().ok_or_else(|| {
                    invalid("\"image\" must be a picture name, a 0-based index or an anchor cell like \"H20\"").at("image")
                })? as usize;
                match pics.get(k) {
                    Some(p) => p,
                    None => {
                        let mut rf = Refusal::new(
                            RefusalKind::TargetNotFound,
                            format!(
                                "'{sheet}' has {} picture(s) (0-based); there is no index {k}. Pictures: {list}",
                                pics.len()
                            ),
                        )
                        .at("image");
                        rf.options = options(&pics);
                        return Err(rf);
                    }
                }
            }
            Value::String(s) => {
                let by_name: Vec<&Picture> = pics
                    .iter()
                    .copied()
                    .filter(|p| p.name.trim().eq_ignore_ascii_case(s.trim()))
                    .collect();
                let by_anchor: Vec<&Picture> = match parse_cell(s) {
                    Some(rc) => pics
                        .iter()
                        .copied()
                        .filter(|p| p.anchor == Some(rc))
                        .collect(),
                    None => vec![],
                };
                let hit = if by_name.is_empty() {
                    by_anchor
                } else {
                    by_name
                };
                match hit.len() {
                    1 => hit[0],
                    0 => {
                        let mut rf = Refusal::new(
                            RefusalKind::TargetNotFound,
                            format!("no picture named or anchored at '{s}' on '{sheet}'. Pictures: {list}"),
                        )
                        .at("image");
                        let names: Vec<&str> = pics.iter().map(|p| p.name.as_str()).collect();
                        let near = closest(s, names, 3);
                        let mut cands: Vec<&Picture> = near
                            .iter()
                            .filter_map(|n| pics.iter().copied().find(|p| &p.name == n))
                            .collect();
                        if let Some((r, c)) = parse_cell(s) {
                            // pictures anchored nearest to the given cell
                            let mut by_dist: Vec<&Picture> = pics
                                .iter()
                                .copied()
                                .filter(|p| p.anchor.is_some())
                                .collect();
                            by_dist.sort_by_key(|p| {
                                let (pr, pc) = p.anchor.unwrap_or((0, 0));
                                (pr as i64 - r as i64).abs() + (pc as i64 - c as i64).abs()
                            });
                            cands = by_dist.into_iter().take(3).collect();
                        }
                        rf.options = options(&cands);
                        return Err(rf);
                    }
                    _ => {
                        let mut rf = Refusal::new(
                            RefusalKind::AmbiguousTarget,
                            format!(
                                "{} pictures match '{s}' on '{sheet}': {}",
                                hit.len(),
                                hit.iter().map(|p| label(p)).collect::<Vec<_>>().join(", ")
                            ),
                        )
                        .at("image");
                        rf.options = hit
                            .iter()
                            .take(10)
                            .map(|p| {
                                FixOption::ops(
                                    format!("Replace picture {} (index {})", label(p), p.index),
                                    vec![with(op, "image", json!(p.index))],
                                )
                            })
                            .collect();
                        return Err(rf);
                    }
                }
            }
            _ => return Err(invalid(
                "\"image\" must be a picture name, a 0-based index or an anchor cell like \"H20\"",
            )
            .at("image")),
        };
        let where_ = format!("image:{}/{}", crate::addr::quote_sheet(&sheet), target.name);
        if target.linked {
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!("picture {} is linked to an external file, not embedded; replacing linked pictures is not supported", label(target)),
            )
            .at(where_));
        }
        let (Some(rid), Some(media)) = (target.rid.clone(), target.media.clone()) else {
            return Err(Refusal::new(
                RefusalKind::CorruptPart,
                format!(
                    "picture {} has no embedded image relationship",
                    label(target)
                ),
            )
            .at(where_));
        };
        if !self.pkg.has_part(&media) {
            return Err(Refusal::new(
                RefusalKind::MissingPart,
                format!(
                    "picture {} points at {media}, which is missing",
                    label(target)
                ),
            )
            .at(where_));
        }
        // the new bytes
        let bytes = match (&op["path"], &op["data"]) {
            (Value::String(p), Value::Null) => {
                let max = self.pkg.limits().max_part_bytes;
                let meta = std::fs::metadata(p).map_err(|e| {
                    Refusal::new(RefusalKind::IoError, format!("cannot read '{p}': {e}")).at("path")
                })?;
                if !meta.is_file() {
                    return Err(Refusal::new(RefusalKind::IoError, format!("'{p}' is not a file")).at("path"));
                }
                if meta.len() > max {
                    return Err(Refusal::new(
                        RefusalKind::PartTooLarge,
                        format!("'{p}' is {} bytes; the limit for one part is {max}", meta.len()),
                    )
                    .at("path"));
                }
                std::fs::read(p).map_err(|e| {
                    Refusal::new(RefusalKind::IoError, format!("cannot read '{p}': {e}")).at("path")
                })?
            }
            (Value::Null, Value::String(d)) => base64_decode(d)
                .map_err(|e| invalid(format!("\"data\" is not valid base64: {e}")).at("data"))?,
            (Value::Null, Value::Null) => {
                return Err(invalid(
                    "replace_image needs the new image as \"path\" (a PNG/JPEG/GIF file) or \"data\" (base64)",
                ))
            }
            (Value::String(_), Value::String(_)) => {
                let mut a = op.clone();
                a.as_object_mut().map(|o| o.remove("data"));
                let mut b = op.clone();
                b.as_object_mut().map(|o| o.remove("path"));
                return Err(invalid("give either \"path\" or \"data\", not both")
                    .with_option(FixOption::ops("Use \"path\"", vec![a]))
                    .with_option(FixOption::ops("Use \"data\"", vec![b])));
            }
            _ => return Err(invalid("\"path\" and \"data\" must be strings")),
        };
        let Some((ext, ctype)) = sniff(&bytes) else {
            let head: Vec<String> = bytes.iter().take(8).map(|b| format!("{b:02x}")).collect();
            return Err(invalid(format!(
                "the new image is not a PNG, JPEG or GIF (first bytes: {}); only those formats are accepted",
                if head.is_empty() { "empty".to_string() } else { head.join(" ") }
            ))
            .at(if op["path"].is_string() { "path" } else { "data" }));
        };
        let ct = ContentTypes::load(&self.pkg)?;
        let old_type = ct.type_of(&media).map(|s| s.to_string());
        let old_bytes = self.pkg.part(&media)?;
        let shared = !target.shared_with.is_empty();
        let drawing = target.drawing.clone();
        let rels_part = rels_part_for(&drawing);

        let mut items: Vec<ItemChange> = vec![];
        let mut item = |location: String,
                        what: &str,
                        before: Option<Value>,
                        after: Option<Value>,
                        cause: Cause| {
            items.push(ItemChange {
                location,
                what: what.into(),
                before,
                after,
                cause,
                op: Some(idx),
            });
        };
        let mut xml_parts: Vec<(String, String)> = vec![];
        let mut touched: Vec<String> = vec![];

        let final_media: String = if !shared && old_type.as_deref() == Some(ctype) {
            if *old_bytes == bytes {
                receipt.warnings.push(format!(
                    "picture {} already shows this image; nothing changed",
                    label(target)
                ));
                return Ok(());
            }
            // only this picture uses the part: replace its bytes in place
            self.pkg.set_part(&media, bytes.clone())?;
            touched.push(media.clone());
            media.clone()
        } else {
            // a new media part for this picture only
            let dir = match media.rfind('/') {
                Some(i) => media[..=i].to_string(),
                None => "xl/media/".to_string(),
            };
            let names = self.pkg.part_names();
            let mut k = names
                .iter()
                .filter_map(|n| {
                    let rest = n.strip_prefix(&dir)?;
                    let num: String = rest
                        .strip_prefix("image")?
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    num.parse::<u32>().ok()
                })
                .max()
                .unwrap_or(0)
                + 1;
            let new_part = loop {
                let cand = format!("{dir}image{k}.{ext}");
                if !self.pkg.has_part(&cand) {
                    break cand;
                }
                k += 1;
            };
            // relationship: retarget it when only this picture uses the id,
            // otherwise give the picture a relationship of its own
            let rels_xml = self.pkg.part_str(&rels_part)?;
            let rdoc = Doc::parse(&rels_xml, &rels_part)?;
            let rel_el = rdoc
                .find_all("Relationship")
                .into_iter()
                .find(|&i| rdoc.attr(i, "Id").as_deref() == Some(rid.as_str()))
                .ok_or_else(|| {
                    Refusal::new(
                        RefusalKind::CorruptPart,
                        format!("relationship {rid} is missing"),
                    )
                    .at(rels_part.clone())
                })?;
            let old_target = rdoc.attr(rel_el, "Target").unwrap_or_default();
            let new_target = if old_target.starts_with('/') {
                format!("/{new_part}")
            } else {
                relative_target(&drawing, &new_part)
            };
            let mut rsp = Splicer::new(&rels_xml);
            if target.rid_uses <= 1 {
                rsp.replace(
                    rdoc.evs[rel_el].start,
                    rdoc.evs[rel_el].end,
                    &set_attr(rdoc.raw(rel_el), "Target", &new_target),
                );
                item(
                    format!("rel:{rels_part}#{rid}"),
                    "relationship",
                    Some(json!(old_target)),
                    Some(json!(new_target)),
                    Cause::SideEffect,
                );
            } else {
                let existing = relationships(&self.pkg, &drawing)?;
                let new_id = lumeo_core::rels::next_rel_id(&existing);
                let root = rdoc.root().ok_or_else(|| {
                    Refusal::new(RefusalKind::CorruptPart, "empty relationships part")
                        .at(rels_part.clone())
                })?;
                let p = rdoc.prefix(rel_el);
                let at = rdoc.evs[rdoc.evs[root].close].start;
                rsp.insert(
                    at,
                    &format!(
                        "<{p}Relationship Id=\"{new_id}\" Type=\"{IMAGE_REL}\" Target=\"{}\"/>",
                        crate::xml::esc_attr(&new_target)
                    ),
                );
                item(
                    format!("rel:{rels_part}#{new_id}"),
                    "relationship",
                    None,
                    Some(json!(new_target)),
                    Cause::SideEffect,
                );
                // point this picture's blip at the new id
                let dxml = self.pkg.part_str(&drawing)?;
                let ddoc = Doc::parse(&dxml, &drawing)?;
                let blip = ddoc
                    .find_all("pic")
                    .get(target.ordinal)
                    .and_then(|&pi| {
                        let e = &ddoc.evs[pi];
                        (pi..=e.close).find(|&j| ddoc.evs[j].is_open() && ddoc.local(j) == "blip")
                    })
                    .ok_or_else(|| {
                        Refusal::new(RefusalKind::Internal, "could not locate the picture again")
                            .at(drawing.clone())
                    })?;
                let mut dsp = Splicer::new(&dxml);
                dsp.replace(
                    ddoc.evs[blip].start,
                    ddoc.evs[blip].end,
                    &set_attr(ddoc.raw(blip), &target.rid_attr, &new_id),
                );
                xml_parts.push((drawing.clone(), dsp.finish()));
                item(
                    format!("drawing:{drawing}/pic:{}", target.name),
                    "image_ref",
                    Some(json!(rid)),
                    Some(json!(new_id)),
                    Cause::SideEffect,
                );
            }
            xml_parts.push((rels_part.clone(), rsp.finish()));
            // content type for the new extension
            let mut ct_xml = self.pkg.part_str(CT_PART)?;
            let declared = ct.defaults.get(ext).map(|s| s.as_str());
            if declared != Some(ctype) {
                let cdoc = Doc::parse(&ct_xml, CT_PART)?;
                let root = cdoc.root().ok_or_else(|| {
                    Refusal::new(RefusalKind::CorruptPart, "empty content types").at(CT_PART)
                })?;
                let p = cdoc.prefix(root);
                let (entry, at) = if declared.is_none() {
                    let after_default = cdoc
                        .children(root)
                        .into_iter()
                        .rfind(|&c| cdoc.local(c) == "Default")
                        .map(|c| cdoc.span(c).1);
                    let first = cdoc.children(root).first().map(|&c| cdoc.evs[c].start);
                    (
                        format!("<{p}Default Extension=\"{ext}\" ContentType=\"{ctype}\"/>"),
                        after_default
                            .or(first)
                            .unwrap_or(cdoc.evs[cdoc.evs[root].close].start),
                    )
                } else {
                    (
                        format!("<{p}Override PartName=\"/{new_part}\" ContentType=\"{ctype}\"/>"),
                        cdoc.evs[cdoc.evs[root].close].start,
                    )
                };
                let mut csp = Splicer::new(&ct_xml);
                csp.insert(at, &entry);
                ct_xml = csp.finish();
                item(
                    CT_PART.to_string(),
                    "content_type",
                    None,
                    Some(json!(entry)),
                    Cause::SideEffect,
                );
                xml_parts.push((CT_PART.to_string(), ct_xml));
            }
            self.pkg.add_part(&new_part, bytes.clone())?;
            touched.push(new_part.clone());
            item(
                format!("part:{new_part}"),
                "media_part",
                None,
                Some(json!({"content_type": ctype, "bytes": bytes.len()})),
                Cause::SideEffect,
            );
            if shared {
                receipt.warnings.push(format!(
                    "{media} is also used by {}; picture {} got its own copy {new_part}, so the others keep the old image",
                    target.shared_with.join(", "),
                    label(target)
                ));
            } else {
                // the old part has no other user left
                self.pkg.remove_part(&media)?;
                touched.push(media.clone());
                item(
                    format!("part:{media}"),
                    "media_part",
                    Some(json!({"content_type": old_type, "bytes": old_bytes.len()})),
                    None,
                    Cause::SideEffect,
                );
                if ct.overrides.contains_key(&media.to_ascii_lowercase()) {
                    receipt.warnings.push(format!("{CT_PART} keeps an Override for the removed part {media}; Office ignores it"));
                }
            }
            new_part
        };
        item(
            where_.clone(),
            "image",
            Some(
                json!({"media": media, "content_type": old_type, "bytes": old_bytes.len(), "pixels": pixel_size(&old_bytes)}),
            ),
            Some(
                json!({"media": final_media, "content_type": ctype, "bytes": bytes.len(), "pixels": pixel_size(&bytes)}),
            ),
            Cause::Requested,
        );
        // the box stays; say so when the new picture has another shape
        if let (Some((ow, oh)), Some((nw, nh))) = (pixel_size(&old_bytes), pixel_size(&bytes)) {
            if ow > 0 && oh > 0 && nw > 0 && nh > 0 {
                let a = ow as f64 / oh as f64;
                let b = nw as f64 / nh as f64;
                if (a / b - 1.0).abs() > 0.01 {
                    receipt.warnings.push(format!(
                        "picture {} keeps its size and position; the new image is {nw}x{nh} px and the old one {ow}x{oh} px, so it is stretched to the old box",
                        label(target)
                    ));
                }
            }
        }
        if target.cropped {
            receipt.warnings.push(format!(
                "picture {} has a crop (srcRect) that now applies to the new image",
                label(target)
            ));
        }
        receipt.items.extend(items);
        for (p, _) in &xml_parts {
            touched.push(p.clone());
        }
        for (p, x) in xml_parts {
            if let Err(e) = lumeo_core::xml::check_well_formed(&x) {
                return Err(Refusal::new(
                    RefusalKind::Internal,
                    format!("refusing to write malformed XML: {e}"),
                )
                .at(p));
            }
            self.pkg.set_part(&p, x.into_bytes())?;
        }
        self.reload(&touched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_magic() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("data:image/png;base64,aGk=").unwrap(), b"hi");
        assert!(base64_decode("a$b").is_err());
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest").unwrap().0, "png");
        assert_eq!(sniff(b"\xff\xd8\xff\xe0").unwrap().1, "image/jpeg");
        assert_eq!(sniff(b"GIF89a..").unwrap().0, "gif");
        assert!(sniff(b"<svg").is_none());
        assert_eq!(
            relative_target("xl/drawings/drawing1.xml", "xl/media/image2.png"),
            "../media/image2.png"
        );
    }
}
