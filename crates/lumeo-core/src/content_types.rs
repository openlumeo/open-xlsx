//! `[Content_Types].xml`: maps part names to content types.

use crate::package::Package;
use crate::refusal::{Refusal, RefusalKind, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;

pub const PART: &str = "[Content_Types].xml";

#[derive(Debug, Clone, Default)]
pub struct ContentTypes {
    /// extension (lowercase, no dot) -> type
    pub defaults: HashMap<String, String>,
    /// part name (lowercase, no leading slash) -> type
    pub overrides: HashMap<String, String>,
}

impl ContentTypes {
    pub fn load(pkg: &Package) -> Result<Self> {
        let xml = pkg.part_str(PART)?;
        let mut reader = Reader::from_str(&xml);
        let mut ct = ContentTypes::default();
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                    let local = e.local_name();
                    let mut attrs: HashMap<String, String> = HashMap::new();
                    for a in e.attributes().flatten() {
                        if let Ok(v) = a.unescape_value() {
                            attrs.insert(a.key.as_ref().to_string(), v.to_string());
                        }
                    }
                    match local.as_ref() {
                        "Default" => {
                            if let (Some(ext), Some(t)) =
                                (attrs.get("Extension"), attrs.get("ContentType"))
                            {
                                ct.defaults.insert(ext.to_ascii_lowercase(), t.clone());
                            }
                        }
                        "Override" => {
                            if let (Some(p), Some(t)) =
                                (attrs.get("PartName"), attrs.get("ContentType"))
                            {
                                ct.overrides.insert(
                                    p.trim_start_matches('/').to_ascii_lowercase(),
                                    t.clone(),
                                );
                            }
                        }
                        _ => {}
                    }
                }
                Ok(Event::Eof) => break,
                Err(e) => return Err(Refusal::new(RefusalKind::InvalidXml, e.to_string()).at(PART)),
                _ => {}
            }
        }
        Ok(ct)
    }

    pub fn type_of(&self, part: &str) -> Option<&str> {
        let p = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(t) = self.overrides.get(&p) {
            return Some(t);
        }
        let ext = p.rsplit('.').next()?;
        self.defaults.get(ext).map(|s| s.as_str())
    }

    /// Parts whose content type cannot be determined.
    pub fn untyped_parts(&self, pkg: &Package) -> Vec<String> {
        pkg.part_names()
            .into_iter()
            .filter(|n| n != PART && !n.ends_with('/') && self.type_of(n).is_none())
            .collect()
    }
}

/// Add (or replace) an Override for `part`.
pub fn set_override(pkg: &mut Package, part: &str, content_type: &str) -> Result<()> {
    let xml = pkg.part_str(PART)?;
    let part_name = format!("/{}", part.trim_start_matches('/'));
    let entry = format!(
        r#"<Override PartName="{}" ContentType="{}"/>"#,
        crate::xml::escape_attr(&part_name),
        crate::xml::escape_attr(content_type)
    );
    // Remove an existing override for this part (case-insensitive match on PartName).
    let mut out = String::with_capacity(xml.len() + entry.len());
    let mut rest = xml.as_str();
    let needle = format!(r#"PartName="{}""#, part_name).to_ascii_lowercase();
    while let Some(start) = rest.find("<Override") {
        let end = rest[start..]
            .find("/>")
            .map(|e| start + e + 2)
            .unwrap_or(rest.len());
        let tag = &rest[start..end];
        out.push_str(&rest[..start]);
        if !tag.to_ascii_lowercase().contains(&needle) {
            out.push_str(tag);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    let pos = out
        .rfind("</Types>")
        .ok_or_else(|| Refusal::new(RefusalKind::InvalidXml, "missing </Types>").at(PART))?;
    out.insert_str(pos, &entry);
    pkg.set_part(PART, out.into_bytes())
}
