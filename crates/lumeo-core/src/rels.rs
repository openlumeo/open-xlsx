//! Relationships (`_rels/*.rels`) and the part graph.

use crate::package::Package;
use crate::refusal::{Refusal, RefusalKind, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Relationship {
    pub id: String,
    /// Full type URI, e.g. ".../officeDocument/2006/relationships/worksheet".
    pub rel_type: String,
    /// Target exactly as written in the .rels file.
    pub target: String,
    /// Resolved part name (no leading slash) for internal targets; None for external.
    pub target_part: Option<String>,
    pub external: bool,
}

impl Relationship {
    /// Last path segment of the type URI, e.g. "worksheet", "officeDocument".
    pub fn short_type(&self) -> &str {
        self.rel_type.rsplit('/').next().unwrap_or(&self.rel_type)
    }
}

/// Name of the .rels part for a source part ("" = package root).
pub fn rels_part_for(source: &str) -> String {
    let source = source.trim_start_matches('/');
    if source.is_empty() {
        return "_rels/.rels".to_string();
    }
    match source.rfind('/') {
        Some(i) => format!("{}/_rels/{}.rels", &source[..i], &source[i + 1..]),
        None => format!("_rels/{source}.rels"),
    }
}

/// Source part a .rels part describes ("" for the package root).
pub fn source_for_rels(rels_part: &str) -> Option<String> {
    let p = rels_part.trim_start_matches('/');
    let file = p.strip_suffix(".rels")?;
    let (dir, name) = match file.rfind('/') {
        Some(i) => (&file[..i], &file[i + 1..]),
        None => ("", file),
    };
    let dir = dir.strip_suffix("_rels")?.trim_end_matches('/');
    Some(if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    })
}

/// Resolve a relationship target relative to its source part's directory.
pub fn resolve_target(source: &str, target: &str) -> String {
    let target = target.split('#').next().unwrap_or(target);
    let base: Vec<&str> = if let Some(abs) = target.strip_prefix('/') {
        return normalize(abs.split('/').collect());
    } else {
        let s = source.trim_start_matches('/');
        match s.rfind('/') {
            Some(i) => s[..i].split('/').collect(),
            None => vec![],
        }
    };
    let mut segs = base;
    segs.extend(target.split('/'));
    normalize(segs)
}

fn normalize(segs: Vec<&str>) -> String {
    let mut out: Vec<&str> = vec![];
    for s in segs {
        match s {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

/// Relationships declared by `source` ("" = package root). Missing .rels => empty.
pub fn relationships(pkg: &Package, source: &str) -> Result<Vec<Relationship>> {
    let rels_name = rels_part_for(source);
    if !pkg.has_part(&rels_name) {
        return Ok(vec![]);
    }
    let xml = pkg.part_str(&rels_name)?;
    parse_rels(&xml, source).map_err(|r| r.at(rels_name))
}

pub fn parse_rels(xml: &str, source: &str) -> Result<Vec<Relationship>> {
    let mut reader = Reader::from_str(xml);
    let mut out = vec![];
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e))
                if e.local_name().as_ref() == "Relationship" =>
            {
                let mut id = String::new();
                let mut rel_type = String::new();
                let mut target = String::new();
                let mut external = false;
                for a in e.attributes().flatten() {
                    let v = a
                        .unescape_value()
                        .map_err(|err| Refusal::new(RefusalKind::InvalidXml, err.to_string()))?
                        .to_string();
                    match a.key.as_ref() {
                        "Id" => id = v,
                        "Type" => rel_type = v,
                        "Target" => target = v,
                        "TargetMode" => external = v.eq_ignore_ascii_case("External"),
                        _ => {}
                    }
                }
                let target_part = if external {
                    None
                } else {
                    Some(resolve_target(source, &target))
                };
                out.push(Relationship {
                    id,
                    rel_type,
                    target,
                    target_part,
                    external,
                });
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(Refusal::new(RefusalKind::InvalidXml, e.to_string())),
            _ => {}
        }
    }
    Ok(out)
}

/// Edge in the part graph.
#[derive(Debug, Clone, Serialize)]
pub struct Edge {
    pub source: String,
    pub rel: Relationship,
}

/// Every relationship in the package.
pub fn part_graph(pkg: &Package) -> Result<Vec<Edge>> {
    let mut edges = vec![];
    for name in pkg.part_names() {
        if !name.ends_with(".rels") {
            continue;
        }
        if let Some(source) = source_for_rels(&name) {
            for rel in parse_rels(&pkg.part_str(&name)?, &source).map_err(|r| r.at(name.clone()))? {
                edges.push(Edge {
                    source: source.clone(),
                    rel,
                });
            }
        }
    }
    Ok(edges)
}

/// Internal relationship targets that do not exist (broken links).
pub fn dangling_targets(pkg: &Package) -> Result<Vec<Edge>> {
    Ok(part_graph(pkg)?
        .into_iter()
        .filter(|e| match &e.rel.target_part {
            Some(t) => !pkg.has_part(t),
            None => false,
        })
        .collect())
}

/// Next free rId for a source part.
pub fn next_rel_id(existing: &[Relationship]) -> String {
    let max = existing
        .iter()
        .filter_map(|r| r.id.strip_prefix("rId").and_then(|n| n.parse::<u32>().ok()))
        .max()
        .unwrap_or(0);
    format!("rId{}", max + 1)
}

/// Append a relationship to `source`'s .rels (creating it if needed). Returns the new Id.
pub fn add_relationship(
    pkg: &mut Package,
    source: &str,
    rel_type: &str,
    target: &str,
) -> Result<String> {
    let rels_name = rels_part_for(source);
    let existing = relationships(pkg, source)?;
    let id = next_rel_id(&existing);
    let entry = format!(
        r#"<Relationship Id="{}" Type="{}" Target="{}"/>"#,
        id,
        crate::xml::escape_attr(rel_type),
        crate::xml::escape_attr(target)
    );
    if pkg.has_part(&rels_name) {
        let xml = pkg.part_str(&rels_name)?;
        let pos = xml.rfind("</Relationships>").ok_or_else(|| {
            Refusal::new(RefusalKind::InvalidXml, "missing </Relationships>").at(rels_name.clone())
        })?;
        let mut new = String::with_capacity(xml.len() + entry.len());
        new.push_str(&xml[..pos]);
        new.push_str(&entry);
        new.push_str(&xml[pos..]);
        pkg.set_part(&rels_name, new.into_bytes())?;
    } else {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{entry}</Relationships>"#
        );
        pkg.add_part(&rels_name, xml.into_bytes())?;
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rels_paths() {
        assert_eq!(rels_part_for(""), "_rels/.rels");
        assert_eq!(
            rels_part_for("xl/workbook.xml"),
            "xl/_rels/workbook.xml.rels"
        );
        assert_eq!(
            source_for_rels("xl/_rels/workbook.xml.rels").as_deref(),
            Some("xl/workbook.xml")
        );
        assert_eq!(source_for_rels("_rels/.rels").as_deref(), Some(""));
        assert_eq!(
            resolve_target("xl/workbook.xml", "worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(
            resolve_target("xl/worksheets/sheet1.xml", "../drawings/drawing1.xml"),
            "xl/drawings/drawing1.xml"
        );
        assert_eq!(resolve_target("", "/xl/workbook.xml"), "xl/workbook.xml");
        assert_eq!(resolve_target("", "xl/workbook.xml"), "xl/workbook.xml");
    }
}
