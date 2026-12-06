//! Formula dependency graph: which formula cells depend (transitively) on
//! which cells. Used to clear only the cached values that an edit makes stale.

use crate::addr::Rect;
use crate::formula::{is_dynamic_function, parse_struct_spec, tokenize, TokKind, Token};
use crate::model::{TableInfo, Workbook};
use std::collections::{BTreeSet, HashMap, VecDeque};

#[derive(Debug, Clone, Default)]
pub struct Precedents {
    pub areas: Vec<(usize, Rect)>,
    /// Dependencies that cannot be resolved statically (INDIRECT, OFFSET, external refs...).
    pub dynamic: Vec<String>,
    pub names: Vec<String>,
    pub tables: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub sheet: usize,
    pub row: u32,
    pub col: u32,
    pub prec: Precedents,
}

#[derive(Debug, Clone, Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    by_sheet: Vec<Vec<(Rect, usize)>>,
    dynamic: Vec<usize>,
    pub pos: HashMap<(usize, u32, u32), usize>,
}

fn struct_rect(t: &TableInfo, spec: &str, row: u32) -> Option<Rect> {
    let s = parse_struct_spec(spec)?;
    let (c1, c2) = match &s.cols {
        None => (t.rect.c1, t.rect.c2),
        Some((a, b)) => {
            let i = t.col_index(a)? as u32;
            let j = t.col_index(b)? as u32;
            (t.rect.c1 + i.min(j), t.rect.c1 + i.max(j))
        }
    };
    let data = t.data_rect();
    let mut rows: Option<(u32, u32)> = None;
    let mut add = |a: u32, b: u32| {
        rows = Some(match rows {
            None => (a, b),
            Some((x, y)) => (x.min(a), y.max(b)),
        })
    };
    if s.this_row {
        add(row, row);
    }
    if s.all {
        add(t.rect.r1, t.rect.r2);
    }
    if s.headers && t.header_rows > 0 {
        add(t.rect.r1, t.rect.r1 + t.header_rows - 1);
    }
    if s.totals && t.totals_rows > 0 {
        add(t.rect.r2 + 1 - t.totals_rows, t.rect.r2);
    }
    if s.data || (!s.this_row && !s.all && !s.headers && !s.totals) {
        if let Some(d) = data {
            add(d.r1, d.r2);
        } else {
            add(t.rect.r1, t.rect.r1);
        }
    }
    let (r1, r2) = rows?;
    Some(Rect::new(r1, c1, r2, c2))
}

/// Resolve the precedents of a formula evaluated at (sheet, row, col).
pub fn precedents(wb: &Workbook, sheet: Option<usize>, row: u32, col: u32, f: &str) -> Precedents {
    let mut p = Precedents::default();
    collect(wb, sheet, row, col, f, &tokenize(f), &mut p, 0);
    p.names.sort();
    p.names.dedup();
    p.tables.sort();
    p.tables.dedup();
    p
}

#[allow(clippy::too_many_arguments)]
fn collect(
    wb: &Workbook,
    ctx: Option<usize>,
    row: u32,
    col: u32,
    f: &str,
    toks: &[Token],
    p: &mut Precedents,
    depth: usize,
) {
    if depth > 8 {
        p.dynamic.push("defined names nest too deeply".into());
        return;
    }
    for t in toks {
        match &t.kind {
            TokKind::Ref { sheet, area } => {
                let Some(area) = area else { continue };
                match sheet {
                    None => {
                        if let Some(s) = ctx {
                            p.areas.push((s, area.rect()));
                        } else {
                            p.dynamic.push(format!(
                                "unqualified reference {} outside a sheet",
                                area.text()
                            ));
                        }
                    }
                    Some(sr) if sr.book.is_some() => {
                        p.dynamic
                            .push(format!("external reference {}", &f[t.start..t.end]));
                    }
                    Some(sr) => {
                        let a = wb.sheet_index(&sr.first);
                        let b = sr.last.as_ref().and_then(|l| wb.sheet_index(l)).or(a);
                        if let (Some(a), Some(b)) = (a, b) {
                            for s in a.min(b)..=a.max(b) {
                                p.areas.push((s, area.rect()));
                            }
                        }
                    }
                }
            }
            TokKind::Func(name) => {
                if is_dynamic_function(name) {
                    p.dynamic
                        .push(format!("{} function", name.to_ascii_uppercase()));
                }
            }
            TokKind::Name { sheet, name } => {
                let scope = match sheet {
                    Some(sr) => wb.sheet_index(&sr.first),
                    None => ctx,
                };
                if let Some(d) = wb.name(name, scope) {
                    p.names.push(d.name.clone());
                    let inner = tokenize(&d.formula);
                    let nctx = d.local_sheet.or(ctx);
                    collect(wb, nctx, row, col, &d.formula, &inner, p, depth + 1);
                } else if let Some(tb) = wb.table(name) {
                    p.tables.push(tb.name.clone());
                    if let Some(d) = tb.data_rect() {
                        p.areas.push((tb.sheet, d));
                    }
                }
            }
            TokKind::Struct { table, spec } => {
                let tb = match table {
                    Some(n) => wb.table(n),
                    None => ctx.and_then(|s| wb.table_at(s, row, col)),
                };
                match tb.and_then(|tb| struct_rect(tb, spec, row).map(|r| (tb, r))) {
                    Some((tb, r)) => {
                        p.tables.push(tb.name.clone());
                        p.areas.push((tb.sheet, r));
                    }
                    None => p
                        .dynamic
                        .push(format!("structured reference {}", &f[t.start..t.end])),
                }
            }
            _ => {}
        }
    }
}

impl Graph {
    pub fn build(wb: &Workbook) -> Graph {
        let mut g = Graph {
            by_sheet: vec![vec![]; wb.sheets.len()],
            ..Default::default()
        };
        for (si, s) in wb.sheets.iter().enumerate() {
            for (&(r, c), cell) in &s.data.cells {
                let Some(f) = &cell.formula else { continue };
                let prec = precedents(wb, Some(si), r, c, f);
                let id = g.nodes.len();
                for (ps, rect) in &prec.areas {
                    if let Some(v) = g.by_sheet.get_mut(*ps) {
                        v.push((*rect, id));
                    }
                }
                if !prec.dynamic.is_empty() {
                    g.dynamic.push(id);
                }
                g.pos.insert((si, r, c), id);
                g.nodes.push(Node {
                    sheet: si,
                    row: r,
                    col: c,
                    prec,
                });
            }
        }
        g
    }

    /// Formula nodes that transitively depend on any of the seed areas.
    /// Returns (node ids, used_dynamic_fallback).
    pub fn dependents(&self, seeds: &[(usize, Rect)]) -> (BTreeSet<usize>, bool) {
        let mut out = BTreeSet::new();
        if seeds.is_empty() {
            return (out, false);
        }
        let mut queue: VecDeque<(usize, Rect)> = seeds.iter().copied().collect();
        let mut used_dynamic = false;
        for &d in &self.dynamic {
            if out.insert(d) {
                used_dynamic = true;
                let n = &self.nodes[d];
                queue.push_back((n.sheet, Rect::cell(n.row, n.col)));
            }
        }
        while let Some((s, area)) = queue.pop_front() {
            let Some(list) = self.by_sheet.get(s) else {
                continue;
            };
            for (rect, id) in list {
                if rect.intersects(&area) && out.insert(*id) {
                    let n = &self.nodes[*id];
                    queue.push_back((n.sheet, Rect::cell(n.row, n.col)));
                }
            }
        }
        (out, used_dynamic)
    }

    /// Like [`Graph::dependents`], but gives up (`None`) once more than
    /// `budget` areas had to be expanded: each expansion scans every reference
    /// of a sheet, so an unbounded walk from thousands of seeds is too slow
    /// for a read.
    pub fn dependents_bounded(
        &self,
        seeds: &[(usize, Rect)],
        budget: usize,
    ) -> Option<BTreeSet<usize>> {
        let mut out = BTreeSet::new();
        if seeds.is_empty() {
            return Some(out);
        }
        let mut queue: VecDeque<(usize, Rect)> = seeds.iter().copied().collect();
        for &d in &self.dynamic {
            if out.insert(d) {
                let n = &self.nodes[d];
                queue.push_back((n.sheet, Rect::cell(n.row, n.col)));
            }
        }
        let mut expanded = 0usize;
        while let Some((s, area)) = queue.pop_front() {
            expanded += 1;
            if expanded > budget {
                return None;
            }
            let Some(list) = self.by_sheet.get(s) else {
                continue;
            };
            for (rect, id) in list {
                if rect.intersects(&area) && out.insert(*id) {
                    let n = &self.nodes[*id];
                    queue.push_back((n.sheet, Rect::cell(n.row, n.col)));
                }
            }
        }
        Some(out)
    }

    /// Direct dependents of a cell area.
    pub fn direct_dependents(&self, sheet: usize, area: &Rect) -> Vec<usize> {
        let mut v: Vec<usize> = self
            .by_sheet
            .get(sheet)
            .map(|l| {
                l.iter()
                    .filter(|(r, _)| r.intersects(area))
                    .map(|(_, id)| *id)
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v.dedup();
        v
    }

    pub fn dynamic_nodes(&self) -> &[usize] {
        &self.dynamic
    }
}
