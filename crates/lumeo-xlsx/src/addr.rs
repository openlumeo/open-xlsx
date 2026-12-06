//! A1 addressing: columns, cells, rectangles, sqref lists, sheet-name quoting.

pub const MAX_ROW: u32 = 1_048_576;
pub const MAX_COL: u32 = 16_384;

pub fn col_letters(mut c: u32) -> String {
    let mut s = Vec::new();
    while c > 0 {
        let r = (c - 1) % 26;
        s.push(b'A' + r as u8);
        c = (c - 1) / 26;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

pub fn letters_col(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 3 {
        return None;
    }
    let mut c: u32 = 0;
    for ch in s.chars() {
        if !ch.is_ascii_alphabetic() {
            return None;
        }
        c = c * 26 + (ch.to_ascii_uppercase() as u32 - 'A' as u32 + 1);
    }
    if c == 0 || c > MAX_COL {
        None
    } else {
        Some(c)
    }
}

pub fn cell_name(row: u32, col: u32) -> String {
    format!("{}{}", col_letters(col), row)
}

/// "B4" / "$B$4" -> (row, col)
pub fn parse_cell(s: &str) -> Option<(u32, u32)> {
    let s = s.trim();
    let t: String = s.chars().filter(|&c| c != '$').collect();
    let split = t.find(|c: char| c.is_ascii_digit())?;
    let (l, d) = t.split_at(split);
    let col = letters_col(l)?;
    if d.is_empty() || !d.chars().all(|c| c.is_ascii_digit()) || d.len() > 7 {
        return None;
    }
    let row: u32 = d.parse().ok()?;
    if row == 0 || row > MAX_ROW {
        return None;
    }
    Some((row, col))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Rect {
    pub r1: u32,
    pub c1: u32,
    pub r2: u32,
    pub c2: u32,
}

impl Rect {
    pub fn cell(r: u32, c: u32) -> Self {
        Rect {
            r1: r,
            c1: c,
            r2: r,
            c2: c,
        }
    }
    pub fn new(r1: u32, c1: u32, r2: u32, c2: u32) -> Self {
        Rect {
            r1: r1.min(r2),
            c1: c1.min(c2),
            r2: r1.max(r2),
            c2: c1.max(c2),
        }
    }
    pub fn contains(&self, r: u32, c: u32) -> bool {
        r >= self.r1 && r <= self.r2 && c >= self.c1 && c <= self.c2
    }
    pub fn contains_rect(&self, o: &Rect) -> bool {
        o.r1 >= self.r1 && o.r2 <= self.r2 && o.c1 >= self.c1 && o.c2 <= self.c2
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        self.r1 <= o.r2 && o.r1 <= self.r2 && self.c1 <= o.c2 && o.c1 <= self.c2
    }
    pub fn union(&self, o: &Rect) -> Rect {
        Rect {
            r1: self.r1.min(o.r1),
            c1: self.c1.min(o.c1),
            r2: self.r2.max(o.r2),
            c2: self.c2.max(o.c2),
        }
    }
    pub fn is_cell(&self) -> bool {
        self.r1 == self.r2 && self.c1 == self.c2
    }
    pub fn rows(&self) -> u32 {
        self.r2 - self.r1 + 1
    }
    pub fn cols(&self) -> u32 {
        self.c2 - self.c1 + 1
    }
    pub fn cells(&self) -> u64 {
        self.rows() as u64 * self.cols() as u64
    }
    pub fn a1(&self) -> String {
        if self.is_cell() {
            cell_name(self.r1, self.c1)
        } else if self.r1 == 1 && self.r2 == MAX_ROW {
            format!("{}:{}", col_letters(self.c1), col_letters(self.c2))
        } else if self.c1 == 1 && self.c2 == MAX_COL {
            format!("{}:{}", self.r1, self.r2)
        } else {
            format!(
                "{}:{}",
                cell_name(self.r1, self.c1),
                cell_name(self.r2, self.c2)
            )
        }
    }
    /// Always "A1:B2" form, even for one cell.
    pub fn a1_range(&self) -> String {
        format!(
            "{}:{}",
            cell_name(self.r1, self.c1),
            cell_name(self.r2, self.c2)
        )
    }
    /// "A1", "A1:B2", "A:C", "3:5" (with optional $).
    pub fn parse(s: &str) -> Option<Rect> {
        let s = s.trim();
        if let Some((a, b)) = s.split_once(':') {
            if let (Some(p), Some(q)) = (parse_cell(a), parse_cell(b)) {
                return Some(Rect::new(p.0, p.1, q.0, q.1));
            }
            let a2: String = a.chars().filter(|&c| c != '$').collect();
            let b2: String = b.chars().filter(|&c| c != '$').collect();
            if let (Some(x), Some(y)) = (letters_col(&a2), letters_col(&b2)) {
                return Some(Rect::new(1, x, MAX_ROW, y));
            }
            if let (Ok(x), Ok(y)) = (a2.parse::<u32>(), b2.parse::<u32>()) {
                if x >= 1 && y >= 1 && x <= MAX_ROW && y <= MAX_ROW {
                    return Some(Rect::new(x, 1, y, MAX_COL));
                }
            }
            None
        } else {
            parse_cell(s).map(|(r, c)| Rect::cell(r, c))
        }
    }
}

pub fn parse_sqref(s: &str) -> Vec<Rect> {
    s.split_whitespace().filter_map(Rect::parse).collect()
}

pub fn fmt_sqref(v: &[Rect]) -> String {
    v.iter().map(|r| r.a1()).collect::<Vec<_>>().join(" ")
}

pub(crate) fn looks_like_cell_or_r1c1(s: &str) -> bool {
    if parse_cell(s).is_some() {
        return true;
    }
    let u = s.to_ascii_uppercase();
    // R1C1 style names (R, C, R1, C1, R1C1, RC) must be quoted.
    let b = u.as_bytes();
    if b.is_empty() {
        return false;
    }
    if b[0] == b'R' || b[0] == b'C' {
        let rest = &u[1..];
        let digits_c: Vec<&str> = rest.split('C').collect();
        if rest.chars().all(|c| c.is_ascii_digit() || c == 'C') && digits_c.len() <= 2 {
            return true;
        }
    }
    false
}

pub fn sheet_needs_quote(name: &str) -> bool {
    if name.is_empty() {
        return true;
    }
    let first = name.chars().next().unwrap();
    if first.is_ascii_digit() || first == '.' {
        return true;
    }
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
    {
        return true;
    }
    looks_like_cell_or_r1c1(name)
        || name.eq_ignore_ascii_case("TRUE")
        || name.eq_ignore_ascii_case("FALSE")
}

pub fn quote_sheet(name: &str) -> String {
    if sheet_needs_quote(name) {
        format!("'{}'", name.replace('\'', "''"))
    } else {
        name.to_string()
    }
}

pub fn quote_sheet_always(name: &str) -> String {
    format!("'{}'", name.replace('\'', "''"))
}

/// "Sheet1!B4" style address.
pub fn qualified(sheet: &str, rect: &Rect) -> String {
    format!("{}!{}", quote_sheet(sheet), rect.a1())
}

pub fn qcell(sheet: &str, r: u32, c: u32) -> String {
    format!("{}!{}", quote_sheet(sheet), cell_name(r, c))
}

/// Levenshtein distance (case-insensitive), for "did you mean" options.
pub fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Candidates sorted by closeness; keeps at most `n` reasonably close ones
/// (falls back to the closest when nothing is close).
pub fn closest<'a>(
    target: &str,
    candidates: impl IntoIterator<Item = &'a str>,
    n: usize,
) -> Vec<String> {
    let t = target.to_lowercase();
    let mut v: Vec<(usize, String)> = candidates
        .into_iter()
        .map(|c| {
            let cl = c.to_lowercase();
            let mut d = distance(&t, &cl);
            let (short, long) = if cl.len() <= t.len() {
                (&cl, &t)
            } else {
                (&t, &cl)
            };
            if short.chars().count() >= 4
                && short.len() * 2 >= long.len()
                && long.contains(short.as_str())
            {
                d = d.min(1);
            }
            (d, c.to_string())
        })
        .collect();
    v.sort();
    v.dedup_by(|a, b| a.1 == b.1);
    let limit = (t.chars().count() / 2).max(2);
    let close: Vec<String> = v
        .iter()
        .filter(|(d, _)| *d <= limit)
        .take(n)
        .map(|x| x.1.clone())
        .collect();
    if close.is_empty() {
        v.into_iter().take(n.min(3)).map(|x| x.1).collect()
    } else {
        close
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basics() {
        assert_eq!(col_letters(1), "A");
        assert_eq!(col_letters(26), "Z");
        assert_eq!(col_letters(27), "AA");
        assert_eq!(col_letters(16384), "XFD");
        assert_eq!(letters_col("XFD"), Some(16384));
        assert_eq!(letters_col("XFE"), None);
        assert_eq!(parse_cell("$B$4"), Some((4, 2)));
        assert_eq!(Rect::parse("C:C").unwrap().a1(), "C:C");
        assert_eq!(Rect::parse("3:5").unwrap().a1(), "3:5");
        assert_eq!(Rect::parse("B2:A1").unwrap().a1(), "A1:B2");
        assert!(sheet_needs_quote("Q3 Model"));
        assert!(sheet_needs_quote("A1"));
        assert!(sheet_needs_quote("R1C1"));
        assert!(!sheet_needs_quote("Sheet1"));
        assert_eq!(quote_sheet("Bob's"), "'Bob''s'");
        assert_eq!(
            closest("Sumary", ["Summary", "Model", "Sum"], 2)[0],
            "Summary"
        );
    }
}
