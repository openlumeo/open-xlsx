//! A read-only engine for any OOXML package. Used for formats whose edit
//! engine does not exist yet: it outlines, reads, searches and explains parts,
//! and refuses every edit op.

use crate::text::{strip_tags, TextScope};
use lumeo_core::content_types::ContentTypes;
use lumeo_core::rels::{self, Edge};
use lumeo_core::{Check, FixOption, FormatEngine, Package, Receipt, Refusal, RefusalKind, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

const DEFAULT_READ_CHARS: usize = 4000;
const MAX_READ_CHARS: usize = 200_000;
const DEFAULT_FIND_LIMIT: usize = 50;
const SNIPPET_CHARS: usize = 40;

#[derive(Clone)]
pub struct GenericEngine {
    pkg: Package,
    format: &'static str,
}

/// Estimated tokens of a JSON value (chars / 4, rounded up).
pub(crate) fn tokens(v: &Value) -> usize {
    serde_json::to_string(v)
        .map(|s| s.len())
        .unwrap_or(0)
        .div_ceil(4)
}

fn short_type(ct: &str) -> String {
    ct.strip_prefix("application/vnd.openxmlformats-officedocument.")
        .or_else(|| ct.strip_prefix("application/vnd.openxmlformats-"))
        .unwrap_or(ct)
        .to_string()
}

impl GenericEngine {
    pub fn new(pkg: Package, format: &'static str) -> Self {
        Self { pkg, format }
    }

    fn content_types(&self) -> ContentTypes {
        ContentTypes::load(&self.pkg).unwrap_or_default()
    }

    fn is_xml(&self, ct: &ContentTypes, name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".xml") || lower.ends_with(".rels") || lower.ends_with(".vml") {
            return true;
        }
        ct.type_of(name)
            .map(|t| t.ends_with("+xml") || t.ends_with("/xml"))
            .unwrap_or(false)
    }

    fn main_part(&self) -> Option<String> {
        rels::relationships(&self.pkg, "")
            .ok()?
            .into_iter()
            .find(|r| r.short_type() == "officeDocument")?
            .target_part
    }

    fn resolve(&self, target: &str) -> Result<String> {
        if let Some(c) = self.pkg.resolve(target.trim()) {
            return Ok(c.to_string());
        }
        let needle = target
            .trim()
            .trim_start_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut r = Refusal::new(
            RefusalKind::TargetNotFound,
            format!(
                "no part named '{target}'. This {} has no format engine yet, so targets are package part names such as '{}'; call outline to list them",
                self.format,
                self.main_part().unwrap_or_else(|| "[Content_Types].xml".into())
            ),
        )
        .at(target.to_string());
        if !needle.is_empty() {
            for name in self
                .pkg
                .part_names()
                .into_iter()
                .filter(|n| n.to_ascii_lowercase().contains(&needle))
                .take(3)
            {
                r = r.with_option(FixOption::call(
                    format!("Use part {name}"),
                    json!({"tool": "read", "target": name}),
                ));
            }
        }
        Err(r)
    }

    fn graph(&self) -> (Vec<Edge>, Option<String>) {
        match rels::part_graph(&self.pkg) {
            Ok(g) => (g, None),
            Err(r) => (vec![], Some(r.to_string())),
        }
    }
}

impl FormatEngine for GenericEngine {
    fn format(&self) -> &'static str {
        self.format
    }

    fn package(&self) -> &Package {
        &self.pkg
    }

    fn outline(&self, budget_tokens: usize) -> Result<Value> {
        let ct = self.content_types();
        let (graph, graph_err) = self.graph();
        let main = self.main_part();

        let mut out_n: BTreeMap<String, usize> = BTreeMap::new();
        let mut in_n: BTreeMap<String, usize> = BTreeMap::new();
        let mut by_type: BTreeMap<String, usize> = BTreeMap::new();
        let mut external = 0usize;
        for e in &graph {
            *out_n.entry(e.source.to_ascii_lowercase()).or_default() += 1;
            *by_type.entry(e.rel.short_type().to_string()).or_default() += 1;
            match &e.rel.target_part {
                Some(t) => *in_n.entry(t.to_ascii_lowercase()).or_default() += 1,
                None => external += 1,
            }
        }

        let infos = self.pkg.parts_info();
        let mut listed: Vec<&lumeo_core::package::PartInfo> = infos
            .iter()
            .filter(|i| i.state != "deleted" && !i.name.to_ascii_lowercase().ends_with(".rels"))
            .collect();
        if let Some(m) = &main {
            if let Some(pos) = listed.iter().position(|i| i.name.eq_ignore_ascii_case(m)) {
                let it = listed.remove(pos);
                listed.insert(0, it);
            }
        }
        let rels_parts = infos.len() - listed.len();

        let mut head = json!({
            "format": self.format,
            "engine": "generic",
            "editable": false,
            "note": "No edit engine for this format yet: read, find and explain work on package parts; commit refuses every op.",
            "main_part": main,
            "parts_total": listed.len(),
            "rels_parts": rels_parts,
            "relationships": {"total": graph.len(), "external": external, "by_type": by_type},
            "parts": [],
            "omitted_parts": listed.len(),
        });
        if let Some(e) = graph_err {
            head["relationships"]["error"] = json!(e);
        }
        if tokens(&head) > budget_tokens {
            head["relationships"]
                .as_object_mut()
                .expect("object")
                .remove("by_type");
            head.as_object_mut().expect("object").remove("note");
        }
        // Slack for the omitted_parts / hint fields changing size.
        let slack = 120;
        let mut used = serde_json::to_string(&head).map(|s| s.len()).unwrap_or(0) + slack;
        let budget_chars = budget_tokens.saturating_mul(4);
        if used > budget_chars {
            return Err(Refusal::new(
                RefusalKind::InvalidOp,
                format!(
                    "budget of {budget_tokens} tokens is too small for even the outline header; use at least {}",
                    used.div_ceil(4)
                ),
            )
            .at("budget")
            .with_option(FixOption::call(
                "Ask again with a larger budget",
                json!({"tool": "outline", "budget": used.div_ceil(4) + 200}),
            )));
        }

        let mut parts: Vec<Value> = vec![];
        for info in &listed {
            let mut p = Map::new();
            p.insert("part".into(), json!(info.name));
            if let Some(t) = ct.type_of(&info.name) {
                p.insert("type".into(), json!(short_type(t)));
            }
            p.insert("bytes".into(), json!(info.size));
            let key = info.name.to_ascii_lowercase();
            if let Some(n) = out_n.get(&key) {
                p.insert("rels_out".into(), json!(n));
            }
            if let Some(n) = in_n.get(&key) {
                p.insert("rels_in".into(), json!(n));
            }
            let v = Value::Object(p);
            let len = serde_json::to_string(&v).map(|s| s.len()).unwrap_or(0) + 1;
            if used + len > budget_chars {
                break;
            }
            used += len;
            parts.push(v);
        }
        let omitted = listed.len() - parts.len();
        head["parts"] = Value::Array(parts);
        head["omitted_parts"] = json!(omitted);
        if omitted > 0 {
            head["hint"] = json!("raise the budget to list every part");
        }
        // Hard guarantee: never exceed the budget.
        while tokens(&head) > budget_tokens {
            let arr = head["parts"].as_array_mut().expect("array");
            if arr.pop().is_none() {
                break;
            }
            let n = head["omitted_parts"].as_u64().unwrap_or(0) + 1;
            head["omitted_parts"] = json!(n);
        }
        Ok(head)
    }

    fn read(&self, target: &str, offset: usize, limit: usize) -> Result<Value> {
        let name = self.resolve(target)?;
        let ct = self.content_types();
        let ty = ct.type_of(&name).map(short_type);
        if !self.is_xml(&ct, &name) {
            let bytes = self.pkg.part(&name)?.len();
            return Ok(json!({
                "part": name,
                "type": ty,
                "bytes": bytes,
                "binary": true,
                "note": "binary part; it has no text to read",
            }));
        }
        let text = self.pkg.part_str(&name)?;
        let total = text.chars().count();
        let limit = if limit == 0 {
            DEFAULT_READ_CHARS
        } else {
            limit.min(MAX_READ_CHARS)
        };
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let slice: String = text.chars().skip(start).take(end - start).collect();
        Ok(json!({
            "part": name,
            "type": ty,
            "total_chars": total,
            "offset": start,
            "returned_chars": end - start,
            "next_offset": if end < total { Some(end) } else { None },
            "text": slice,
        }))
    }

    fn find(&self, query: &str, options: &Value) -> Result<Value> {
        if query.is_empty() {
            return Err(
                Refusal::new(RefusalKind::InvalidOp, "the search query is empty").at("query"),
            );
        }
        let empty = Map::new();
        let opts = match options {
            Value::Null => &empty,
            Value::Object(m) => m,
            _ => {
                return Err(Refusal::new(
                    RefusalKind::InvalidOp,
                    "find options must be a JSON object",
                )
                .at("options"))
            }
        };
        const KNOWN: [&str; 4] = ["in", "case_sensitive", "limit", "part"];
        if let Some(k) = opts.keys().find(|k| !KNOWN.contains(&k.as_str())) {
            return Err(Refusal::new(
                RefusalKind::InvalidOp,
                format!(
                    "unknown find option '{k}'; known options: {}",
                    KNOWN.join(", ")
                ),
            )
            .at(format!("options.{k}")));
        }
        let scope_name = opts.get("in").and_then(|v| v.as_str()).unwrap_or("both");
        let scope = TextScope::parse(scope_name).ok_or_else(|| {
            Refusal::new(
                RefusalKind::InvalidOp,
                format!("options.in must be 'values', 'formulas' or 'both', not '{scope_name}'"),
            )
            .at("options.in")
        })?;
        let case_sensitive = opts
            .get("case_sensitive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let limit = opts
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_FIND_LIMIT);
        let only_part = match opts.get("part").and_then(|v| v.as_str()) {
            Some(p) => Some(self.resolve(p)?),
            None => None,
        };

        let ct = self.content_types();
        let needle = if case_sensitive {
            query.to_string()
        } else {
            query.to_lowercase()
        };
        let mut matches = vec![];
        let mut total = 0usize;
        let mut parts_with_hits = 0usize;
        for name in self.pkg.part_names() {
            if let Some(p) = &only_part {
                if &name != p {
                    continue;
                }
            }
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".rels") || name == lumeo_core::content_types::PART {
                continue;
            }
            if !self.is_xml(&ct, &name) {
                continue;
            }
            let Ok(xml) = self.pkg.part_str(&name) else {
                continue;
            };
            let text = strip_tags(&xml, scope);
            let hay = if case_sensitive {
                text.clone()
            } else {
                text.to_lowercase()
            };
            // Snippets come from the original text when lowercasing kept byte offsets.
            let src = if hay.len() == text.len() { &text } else { &hay };
            let mut hit = false;
            for (byte_at, _) in hay.match_indices(&needle) {
                total += 1;
                hit = true;
                if matches.len() < limit {
                    let at = hay[..byte_at].chars().count();
                    let before: String = {
                        let pre: Vec<char> = src[..byte_at].chars().collect();
                        pre[pre.len().saturating_sub(SNIPPET_CHARS)..]
                            .iter()
                            .collect()
                    };
                    let after: String = src[byte_at..]
                        .chars()
                        .take(needle.chars().count() + SNIPPET_CHARS)
                        .collect();
                    let snippet = format!("{before}{after}").replace('\n', " | ");
                    matches.push(json!({"part": name, "at": at, "snippet": snippet.trim()}));
                }
            }
            if hit {
                parts_with_hits += 1;
            }
        }
        Ok(json!({
            "query": query,
            "in": scope_name,
            "case_sensitive": case_sensitive,
            "total": total,
            "parts_with_matches": parts_with_hits,
            "truncated": total > matches.len(),
            "matches": matches,
        }))
    }

    fn explain(&self, target: &str) -> Result<Value> {
        let t = target.trim();
        let root = t.is_empty() || t == "/";
        let name = if root {
            String::new()
        } else {
            self.resolve(t)?
        };
        let ct = self.content_types();
        let out: Vec<Value> = rels::relationships(&self.pkg, &name)?
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "type": r.short_type(),
                    "target": r.target_part.clone().unwrap_or_else(|| r.target.clone()),
                    "external": r.external,
                    "exists": r.target_part.as_ref().map(|p| self.pkg.has_part(p)),
                })
            })
            .collect();
        let (graph, _) = self.graph();
        let inbound: Vec<Value> = if root {
            vec![]
        } else {
            graph
                .iter()
                .filter(|e| {
                    e.rel
                        .target_part
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(&name))
                })
                .map(|e| {
                    json!({
                        "from": if e.source.is_empty() { "(package root)".to_string() } else { e.source.clone() },
                        "id": e.rel.id,
                        "type": e.rel.short_type(),
                    })
                })
                .collect()
        };
        let rels_part = rels::rels_part_for(&name);
        Ok(json!({
            "part": if root { "(package root)".to_string() } else { name.clone() },
            "type": if root { None } else { ct.type_of(&name).map(short_type) },
            "rels_part": if self.pkg.has_part(&rels_part) { Some(rels_part) } else { None },
            "relationships_out": out,
            "relationships_in": inbound,
        }))
    }

    fn apply(&mut self, ops: &[Value], _receipt: &mut Receipt) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        Err(Refusal::new(
            RefusalKind::InvalidOp,
            format!(
                "{} files have no edit engine in this build yet, so this document is read-only: outline, read, find and explain work, but no op can be applied. Do not edit the XML directly",
                self.format
            ),
        )
        .at("ops[0]"))
    }

    fn verify(&self) -> Result<Vec<Check>> {
        Ok(vec![])
    }

    fn op_schema(&self) -> Value {
        json!({
            "format": self.format,
            "engine": "generic",
            "editable": false,
            "ops": [],
            "note": format!("{} has no edit engine in this build yet; every op is refused with invalid_op", self.format),
        })
    }

    fn box_clone(&self) -> Box<dyn FormatEngine> {
        Box::new(self.clone())
    }
}
