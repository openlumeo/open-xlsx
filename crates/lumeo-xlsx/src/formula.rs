//! Excel formula tokenizer for reference rewriting and dependency extraction.
//!
//! Handles string literals, quoted / unquoted / 3D / external sheet prefixes,
//! absolute markers, cell / range / whole-row / whole-column references,
//! structured references (kept verbatim), error literals, functions and names.
//! Rewriting only replaces the text of reference tokens it changes, so every
//! other byte of a formula is preserved.

use crate::addr::{col_letters, letters_col, Rect, MAX_COL, MAX_ROW};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coord {
    pub idx: u32,
    pub abs: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Area {
    Cell {
        row: Coord,
        col: Coord,
    },
    Range {
        r1: Coord,
        c1: Coord,
        r2: Coord,
        c2: Coord,
    },
    Cols {
        c1: Coord,
        c2: Coord,
    },
    Rows {
        r1: Coord,
        r2: Coord,
    },
}

fn fc(c: &Coord) -> String {
    format!("{}{}", if c.abs { "$" } else { "" }, col_letters(c.idx))
}
fn fr(r: &Coord) -> String {
    format!("{}{}", if r.abs { "$" } else { "" }, r.idx)
}

impl Area {
    pub fn rect(&self) -> Rect {
        match self {
            Area::Cell { row, col } => Rect::cell(row.idx, col.idx),
            Area::Range { r1, c1, r2, c2 } => Rect::new(r1.idx, c1.idx, r2.idx, c2.idx),
            Area::Cols { c1, c2 } => Rect::new(1, c1.idx, MAX_ROW, c2.idx),
            Area::Rows { r1, r2 } => Rect::new(r1.idx, 1, r2.idx, MAX_COL),
        }
    }
    pub fn text(&self) -> String {
        match self {
            Area::Cell { row, col } => format!("{}{}", fc(col), fr(row)),
            Area::Range { r1, c1, r2, c2 } => {
                format!("{}{}:{}{}", fc(c1), fr(r1), fc(c2), fr(r2))
            }
            Area::Cols { c1, c2 } => format!("{}:{}", fc(c1), fc(c2)),
            Area::Rows { r1, r2 } => format!("{}:{}", fr(r1), fr(r2)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetRef {
    /// Text before '!' exactly as written (including quotes / [book]).
    pub raw: String,
    pub quoted: bool,
    /// External workbook marker, e.g. "1" for `[1]Sheet1!A1`.
    pub book: Option<String>,
    pub first: String,
    pub last: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokKind {
    /// A reference. `area == None` means `Sheet!#REF!`.
    Ref {
        sheet: Option<SheetRef>,
        area: Option<Area>,
    },
    Func(String),
    Name {
        sheet: Option<SheetRef>,
        name: String,
    },
    /// Structured reference: table name (if written) and the bracket spec.
    Struct {
        table: Option<String>,
        spec: String,
    },
    Str,
    Num,
    Bool,
    Error(String),
    Op,
    Space,
    /// Anything we could not classify (kept verbatim).
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokKind,
    pub start: usize,
    pub end: usize,
}

pub const ERRORS: &[&str] = &[
    "#NULL!",
    "#DIV/0!",
    "#VALUE!",
    "#REF!",
    "#NAME?",
    "#NUM!",
    "#N/A",
    "#GETTING_DATA",
    "#SPILL!",
    "#CALC!",
    "#FIELD!",
    "#BLOCKED!",
    "#UNKNOWN!",
    "#CONNECT!",
    "#BUSY!",
];

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.' || c == '\\' || c == '?'
}

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '\\'
}

/// Try a reference area at byte `i`. Returns (area, end) when the text there is
/// a cell / range / whole-column / whole-row reference not followed by a name char,
/// '(' or '!'.
fn parse_area(s: &str, i: usize) -> Option<(Area, usize)> {
    let b = s.as_bytes();
    // part: $?letters $?digits | $?letters | $?digits
    fn part(b: &[u8], mut i: usize) -> Option<(Option<Coord>, Option<Coord>, usize)> {
        let mut col = None;
        let mut row = None;
        let st = i;
        let mut abs = false;
        if i < b.len() && b[i] == b'$' {
            abs = true;
            i += 1;
        }
        let ls = i;
        while i < b.len() && b[i].is_ascii_alphabetic() && i - ls < 4 {
            i += 1;
        }
        if i > ls {
            let l = std::str::from_utf8(&b[ls..i]).ok()?;
            col = Some(Coord {
                idx: letters_col(l)?,
                abs,
            });
            abs = false;
            if i < b.len() && b[i] == b'$' {
                abs = true;
                i += 1;
            }
        }
        let ds = i;
        while i < b.len() && b[i].is_ascii_digit() && i - ds < 8 {
            i += 1;
        }
        if i > ds {
            let d: u32 = std::str::from_utf8(&b[ds..i]).ok()?.parse().ok()?;
            if d == 0 || d > MAX_ROW {
                return None;
            }
            row = Some(Coord { idx: d, abs });
        } else if abs && col.is_some() {
            // "$A$" is not valid
            return None;
        }
        if col.is_none() && row.is_none() {
            return None;
        }
        let _ = st;
        Some((col, row, i))
    }
    let (c1, r1, j) = part(b, i)?;
    let end_ok = |k: usize| -> bool {
        match s[k..].chars().next() {
            None => true,
            Some(ch) => !(is_name_char(ch) || ch == '(' || ch == '!' || ch == '[' || ch == '$'),
        }
    };
    if j < b.len() && b[j] == b':' {
        if let Some((c2, r2, k)) = part(b, j + 1) {
            let area = match (c1, r1, c2, r2) {
                (Some(c1), Some(r1), Some(c2), Some(r2)) => Some(Area::Range { r1, c1, r2, c2 }),
                (Some(c1), None, Some(c2), None) => Some(Area::Cols { c1, c2 }),
                (None, Some(r1), None, Some(r2)) => Some(Area::Rows { r1, r2 }),
                _ => None,
            };
            if let Some(a) = area {
                if end_ok(k) {
                    return Some((a, k));
                }
            }
        }
    }
    if let (Some(col), Some(row)) = (c1, r1) {
        if end_ok(j) {
            return Some((Area::Cell { row, col }, j));
        }
    }
    None
}

/// Tokenize a formula (without the leading '='). Never fails.
pub fn tokenize(f: &str) -> Vec<Token> {
    let mut toks = Vec::new();
    let b = f.as_bytes();
    let mut i = 0;
    let push = |toks: &mut Vec<Token>, kind: TokKind, s: usize, e: usize| {
        toks.push(Token {
            kind,
            start: s,
            end: e,
        })
    };
    while i < b.len() {
        let ch = f[i..].chars().next().unwrap();
        let st = i;
        // string literal
        if ch == '"' {
            i += 1;
            loop {
                match b.get(i) {
                    None => break,
                    Some(b'"') => {
                        if b.get(i + 1) == Some(&b'"') {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    }
                    Some(_) => i += f[i..].chars().next().unwrap().len_utf8(),
                }
            }
            push(&mut toks, TokKind::Str, st, i);
            continue;
        }
        if ch.is_whitespace() {
            while i < b.len() && f[i..].chars().next().unwrap().is_whitespace() {
                i += f[i..].chars().next().unwrap().len_utf8();
            }
            push(&mut toks, TokKind::Space, st, i);
            continue;
        }
        // quoted sheet prefix
        if ch == '\'' {
            let mut j = i + 1;
            let mut closed = false;
            while j < b.len() {
                if b[j] == b'\'' {
                    if b.get(j + 1) == Some(&b'\'') {
                        j += 2;
                        continue;
                    }
                    closed = true;
                    break;
                }
                j += f[j..].chars().next().unwrap().len_utf8();
            }
            if closed && b.get(j + 1) == Some(&b'!') {
                let inner = f[i + 1..j].replace("''", "'");
                let (book, rest) = split_book(&inner);
                let (first, last) = split_3d(&rest);
                let sheet = SheetRef {
                    raw: f[i..j + 1].to_string(),
                    quoted: true,
                    book,
                    first,
                    last,
                };
                let k = j + 2;
                i = after_sheet(f, k, sheet, st, &mut toks);
                continue;
            }
            i = if closed { j + 1 } else { b.len() };
            push(&mut toks, TokKind::Other, st, i);
            continue;
        }
        // bracket: external book prefix or structured ref without table
        if ch == '[' {
            let close = match_bracket(f, i);
            if let Some(c) = close {
                // external: [n]Sheet!...
                let mut k = c + 1;
                let ns = k;
                while k < b.len() && is_name_char(f[k..].chars().next().unwrap()) {
                    k += f[k..].chars().next().unwrap().len_utf8();
                }
                if k > ns && b.get(k) == Some(&b'!') {
                    let sheet = SheetRef {
                        raw: f[i..k].to_string(),
                        quoted: false,
                        book: Some(f[i + 1..c].to_string()),
                        first: f[ns..k].to_string(),
                        last: None,
                    };
                    i = after_sheet(f, k + 1, sheet, st, &mut toks);
                    continue;
                }
                push(
                    &mut toks,
                    TokKind::Struct {
                        table: None,
                        spec: f[i..c + 1].to_string(),
                    },
                    st,
                    c + 1,
                );
                i = c + 1;
                continue;
            }
            i = b.len();
            push(&mut toks, TokKind::Other, st, i);
            continue;
        }
        if ch == '#' {
            let up = f[i..].to_ascii_uppercase();
            if let Some(e) = ERRORS.iter().find(|e| up.starts_with(*e)) {
                i += e.len();
                push(&mut toks, TokKind::Error(e.to_string()), st, i);
                continue;
            }
            i += 1;
            push(&mut toks, TokKind::Op, st, i);
            continue;
        }
        // reference first ($A$1, A1, A:A, 1:1)
        if ch == '$' || ch.is_ascii_alphanumeric() {
            {
                if let Some((area, e)) = parse_area(f, i) {
                    // a digit-led match must be a row range (not a number)
                    let digit_led = ch.is_ascii_digit();
                    if !digit_led || matches!(area, Area::Rows { .. }) {
                        push(
                            &mut toks,
                            TokKind::Ref {
                                sheet: None,
                                area: Some(area),
                            },
                            st,
                            e,
                        );
                        i = e;
                        continue;
                    }
                }
            }
        }
        if ch.is_ascii_digit() || (ch == '.' && b.get(i + 1).is_some_and(|c| c.is_ascii_digit())) {
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                let mut k = i + 1;
                if k < b.len() && (b[k] == b'+' || b[k] == b'-') {
                    k += 1;
                }
                if k < b.len() && b[k].is_ascii_digit() {
                    i = k;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            push(&mut toks, TokKind::Num, st, i);
            continue;
        }
        if is_name_start(ch) {
            let mut j = i;
            while j < b.len() && is_name_char(f[j..].chars().next().unwrap()) {
                j += f[j..].chars().next().unwrap().len_utf8();
            }
            let ident = &f[i..j];
            // unquoted 3D: Sheet1:Sheet3!A1
            if b.get(j) == Some(&b':') {
                let mut k = j + 1;
                while k < b.len() && is_name_char(f[k..].chars().next().unwrap()) {
                    k += f[k..].chars().next().unwrap().len_utf8();
                }
                if k > j + 1 && b.get(k) == Some(&b'!') {
                    let sheet = SheetRef {
                        raw: f[i..k].to_string(),
                        quoted: false,
                        book: None,
                        first: ident.to_string(),
                        last: Some(f[j + 1..k].to_string()),
                    };
                    i = after_sheet(f, k + 1, sheet, st, &mut toks);
                    continue;
                }
            }
            if b.get(j) == Some(&b'!') {
                let sheet = SheetRef {
                    raw: ident.to_string(),
                    quoted: false,
                    book: None,
                    first: ident.to_string(),
                    last: None,
                };
                i = after_sheet(f, j + 1, sheet, st, &mut toks);
                continue;
            }
            if b.get(j) == Some(&b'(') {
                push(&mut toks, TokKind::Func(ident.to_string()), st, j);
                i = j;
                continue;
            }
            if b.get(j) == Some(&b'[') {
                if let Some(c) = match_bracket(f, j) {
                    push(
                        &mut toks,
                        TokKind::Struct {
                            table: Some(ident.to_string()),
                            spec: f[j..c + 1].to_string(),
                        },
                        st,
                        c + 1,
                    );
                    i = c + 1;
                    continue;
                }
            }
            let up = ident.to_ascii_uppercase();
            if up == "TRUE" || up == "FALSE" {
                push(&mut toks, TokKind::Bool, st, j);
            } else {
                push(
                    &mut toks,
                    TokKind::Name {
                        sheet: None,
                        name: ident.to_string(),
                    },
                    st,
                    j,
                );
            }
            i = j;
            continue;
        }
        i += ch.len_utf8();
        push(&mut toks, TokKind::Op, st, i);
    }
    toks
}

fn split_book(inner: &str) -> (Option<String>, String) {
    if let Some(rest) = inner.strip_prefix('[') {
        if let Some(c) = rest.find(']') {
            return (Some(rest[..c].to_string()), rest[c + 1..].to_string());
        }
    }
    // path-qualified external: 'C:\dir\[Book.xlsx]Sheet'
    if let Some(o) = inner.find('[') {
        if let Some(c) = inner[o..].find(']') {
            return (
                Some(inner[..o + c + 1].to_string()),
                inner[o + c + 1..].to_string(),
            );
        }
    }
    (None, inner.to_string())
}

fn split_3d(s: &str) -> (String, Option<String>) {
    match s.split_once(':') {
        Some((a, b)) if !a.is_empty() && !b.is_empty() => (a.to_string(), Some(b.to_string())),
        _ => (s.to_string(), None),
    }
}

fn match_bracket(f: &str, open: usize) -> Option<usize> {
    let b = f.as_bytes();
    let mut depth = 0i32;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'\'' => {
                // escape char inside structured refs
                i += 2;
                continue;
            }
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn after_sheet(f: &str, k: usize, sheet: SheetRef, st: usize, toks: &mut Vec<Token>) -> usize {
    let up = f[k..].to_ascii_uppercase();
    if up.starts_with("#REF!") {
        toks.push(Token {
            kind: TokKind::Ref {
                sheet: Some(sheet),
                area: None,
            },
            start: st,
            end: k + 5,
        });
        return k + 5;
    }
    if let Some((area, e)) = parse_area(f, k) {
        toks.push(Token {
            kind: TokKind::Ref {
                sheet: Some(sheet),
                area: Some(area),
            },
            start: st,
            end: e,
        });
        return e;
    }
    // sheet-scoped name
    let b = f.as_bytes();
    let mut j = k;
    while j < b.len() && is_name_char(f[j..].chars().next().unwrap()) {
        j += f[j..].chars().next().unwrap().len_utf8();
    }
    toks.push(Token {
        kind: TokKind::Name {
            sheet: Some(sheet),
            name: f[k..j].to_string(),
        },
        start: st,
        end: j,
    });
    j.max(k)
}

/// Rebuild a formula, replacing token texts where `map` returns Some.
pub fn rewrite(f: &str, toks: &[Token], mut map: impl FnMut(&Token) -> Option<String>) -> String {
    let mut out = String::with_capacity(f.len() + 8);
    let mut cur = 0;
    for t in toks {
        if let Some(rep) = map(t) {
            out.push_str(&f[cur..t.start]);
            out.push_str(&rep);
            cur = t.end;
        }
    }
    out.push_str(&f[cur..]);
    out
}

pub fn sheet_prefix_text(s: &SheetRef) -> String {
    s.raw.clone()
}

/// Shift the relative parts of every reference by (drow, dcol), as when a
/// formula is copied or a shared formula is expanded. Out-of-sheet -> #REF!.
pub fn translate(f: &str, drow: i64, dcol: i64) -> String {
    if drow == 0 && dcol == 0 {
        return f.to_string();
    }
    let toks = tokenize(f);
    rewrite(f, &toks, |t| {
        if let TokKind::Ref {
            sheet,
            area: Some(area),
        } = &t.kind
        {
            let mv = |c: &Coord, d: i64, max: u32| -> Option<Coord> {
                if c.abs {
                    return Some(*c);
                }
                let n = c.idx as i64 + d;
                if n < 1 || n > max as i64 {
                    None
                } else {
                    Some(Coord {
                        idx: n as u32,
                        abs: false,
                    })
                }
            };
            let na = match area {
                Area::Cell { row, col } => (|| {
                    Some(Area::Cell {
                        row: mv(row, drow, MAX_ROW)?,
                        col: mv(col, dcol, MAX_COL)?,
                    })
                })(),
                Area::Range { r1, c1, r2, c2 } => (|| {
                    Some(Area::Range {
                        r1: mv(r1, drow, MAX_ROW)?,
                        c1: mv(c1, dcol, MAX_COL)?,
                        r2: mv(r2, drow, MAX_ROW)?,
                        c2: mv(c2, dcol, MAX_COL)?,
                    })
                })(),
                Area::Cols { c1, c2 } => (|| {
                    Some(Area::Cols {
                        c1: mv(c1, dcol, MAX_COL)?,
                        c2: mv(c2, dcol, MAX_COL)?,
                    })
                })(),
                Area::Rows { r1, r2 } => (|| {
                    Some(Area::Rows {
                        r1: mv(r1, drow, MAX_ROW)?,
                        r2: mv(r2, drow, MAX_ROW)?,
                    })
                })(),
            };
            let prefix = sheet
                .as_ref()
                .map(|s| format!("{}!", s.raw))
                .unwrap_or_default();
            let new = match na {
                Some(a) => format!("{prefix}{}", a.text()),
                None => format!("{prefix}#REF!"),
            };
            if new != f[t.start..t.end] {
                return Some(new);
            }
        }
        None
    })
}

/// Paren balance and string termination check.
pub fn syntax_problem(f: &str) -> Option<String> {
    let toks = tokenize(f);
    let mut depth = 0i32;
    for t in &toks {
        let txt = &f[t.start..t.end];
        match t.kind {
            TokKind::Str if !(txt.len() >= 2 && txt.ends_with('"')) => {
                return Some("a string literal is not closed (missing \")".into());
            }
            TokKind::Op if txt == "(" => depth += 1,
            TokKind::Op if txt == ")" => {
                depth -= 1;
                if depth < 0 {
                    return Some("there is a ')' without a matching '('".into());
                }
            }
            TokKind::Other => return Some(format!("could not read '{txt}'")),
            _ => {}
        }
    }
    if depth > 0 {
        return Some(format!("{depth} '(' not closed"));
    }
    if f.trim().is_empty() {
        return Some("the formula is empty".into());
    }
    None
}

/// Known worksheet function names (upper case, without _xlfn. prefix).
pub const FUNCTIONS: &[&str] = &[
    "ABS",
    "ACCRINT",
    "ACCRINTM",
    "ACOS",
    "ACOSH",
    "ACOT",
    "ACOTH",
    "ADDRESS",
    "AGGREGATE",
    "AMORDEGRC",
    "AMORLINC",
    "AND",
    "ARABIC",
    "AREAS",
    "ARRAYTOTEXT",
    "ASC",
    "ASIN",
    "ASINH",
    "ATAN",
    "ATAN2",
    "ATANH",
    "AVEDEV",
    "AVERAGE",
    "AVERAGEA",
    "AVERAGEIF",
    "AVERAGEIFS",
    "BAHTTEXT",
    "BASE",
    "BESSELI",
    "BESSELJ",
    "BESSELK",
    "BESSELY",
    "BETA.DIST",
    "BETA.INV",
    "BETADIST",
    "BETAINV",
    "BIN2DEC",
    "BIN2HEX",
    "BIN2OCT",
    "BINOM.DIST",
    "BINOM.DIST.RANGE",
    "BINOM.INV",
    "BINOMDIST",
    "BITAND",
    "BITLSHIFT",
    "BITOR",
    "BITRSHIFT",
    "BITXOR",
    "BYCOL",
    "BYROW",
    "CALL",
    "CEILING",
    "CEILING.MATH",
    "CEILING.PRECISE",
    "CELL",
    "CHAR",
    "CHIDIST",
    "CHIINV",
    "CHITEST",
    "CHISQ.DIST",
    "CHISQ.DIST.RT",
    "CHISQ.INV",
    "CHISQ.INV.RT",
    "CHISQ.TEST",
    "CHOOSE",
    "CHOOSECOLS",
    "CHOOSEROWS",
    "CLEAN",
    "CODE",
    "COLUMN",
    "COLUMNS",
    "COMBIN",
    "COMBINA",
    "COMPLEX",
    "CONCAT",
    "CONCATENATE",
    "CONFIDENCE",
    "CONFIDENCE.NORM",
    "CONFIDENCE.T",
    "CONVERT",
    "CORREL",
    "COS",
    "COSH",
    "COT",
    "COTH",
    "COUNT",
    "COUNTA",
    "COUNTBLANK",
    "COUNTIF",
    "COUNTIFS",
    "COUPDAYBS",
    "COUPDAYS",
    "COUPDAYSNC",
    "COUPNCD",
    "COUPNUM",
    "COUPPCD",
    "COVAR",
    "COVARIANCE.P",
    "COVARIANCE.S",
    "CRITBINOM",
    "CSC",
    "CSCH",
    "CUBEKPIMEMBER",
    "CUBEMEMBER",
    "CUBEMEMBERPROPERTY",
    "CUBERANKEDMEMBER",
    "CUBESET",
    "CUBESETCOUNT",
    "CUBEVALUE",
    "CUMIPMT",
    "CUMPRINC",
    "DATE",
    "DATEDIF",
    "DATEVALUE",
    "DAVERAGE",
    "DAY",
    "DAYS",
    "DAYS360",
    "DB",
    "DBCS",
    "DCOUNT",
    "DCOUNTA",
    "DDB",
    "DEC2BIN",
    "DEC2HEX",
    "DEC2OCT",
    "DECIMAL",
    "DEGREES",
    "DELTA",
    "DEVSQ",
    "DGET",
    "DISC",
    "DMAX",
    "DMIN",
    "DOLLAR",
    "DOLLARDE",
    "DOLLARFR",
    "DPRODUCT",
    "DROP",
    "DSTDEV",
    "DSTDEVP",
    "DSUM",
    "DURATION",
    "DVAR",
    "DVARP",
    "EDATE",
    "EFFECT",
    "ENCODEURL",
    "EOMONTH",
    "ERF",
    "ERF.PRECISE",
    "ERFC",
    "ERFC.PRECISE",
    "ERROR.TYPE",
    "EUROCONVERT",
    "EVEN",
    "EXACT",
    "EXP",
    "EXPAND",
    "EXPON.DIST",
    "EXPONDIST",
    "F.DIST",
    "F.DIST.RT",
    "F.INV",
    "F.INV.RT",
    "F.TEST",
    "FACT",
    "FACTDOUBLE",
    "FALSE",
    "FDIST",
    "FILTER",
    "FILTERXML",
    "FIND",
    "FINDB",
    "FINV",
    "FISHER",
    "FISHERINV",
    "FIXED",
    "FLOOR",
    "FLOOR.MATH",
    "FLOOR.PRECISE",
    "FORECAST",
    "FORECAST.ETS",
    "FORECAST.ETS.CONFINT",
    "FORECAST.ETS.SEASONALITY",
    "FORECAST.ETS.STAT",
    "FORECAST.LINEAR",
    "FORMULATEXT",
    "FREQUENCY",
    "FTEST",
    "FV",
    "FVSCHEDULE",
    "GAMMA",
    "GAMMA.DIST",
    "GAMMA.INV",
    "GAMMADIST",
    "GAMMAINV",
    "GAMMALN",
    "GAMMALN.PRECISE",
    "GAUSS",
    "GCD",
    "GEOMEAN",
    "GESTEP",
    "GETPIVOTDATA",
    "GROUPBY",
    "GROWTH",
    "HARMEAN",
    "HEX2BIN",
    "HEX2DEC",
    "HEX2OCT",
    "HLOOKUP",
    "HOUR",
    "HSTACK",
    "HYPERLINK",
    "HYPGEOM.DIST",
    "HYPGEOMDIST",
    "IF",
    "IFERROR",
    "IFNA",
    "IFS",
    "IMABS",
    "IMAGE",
    "IMAGINARY",
    "IMARGUMENT",
    "IMCONJUGATE",
    "IMCOS",
    "IMCOSH",
    "IMCOT",
    "IMCSC",
    "IMCSCH",
    "IMDIV",
    "IMEXP",
    "IMLN",
    "IMLOG10",
    "IMLOG2",
    "IMPOWER",
    "IMPRODUCT",
    "IMREAL",
    "IMSEC",
    "IMSECH",
    "IMSIN",
    "IMSINH",
    "IMSQRT",
    "IMSUB",
    "IMSUM",
    "IMTAN",
    "INDEX",
    "INDIRECT",
    "INFO",
    "INT",
    "INTERCEPT",
    "INTRATE",
    "IPMT",
    "IRR",
    "ISBLANK",
    "ISERR",
    "ISERROR",
    "ISEVEN",
    "ISFORMULA",
    "ISLOGICAL",
    "ISNA",
    "ISNONTEXT",
    "ISNUMBER",
    "ISO.CEILING",
    "ISODD",
    "ISOMITTED",
    "ISOWEEKNUM",
    "ISPMT",
    "ISREF",
    "ISTEXT",
    "JIS",
    "KURT",
    "LAMBDA",
    "LARGE",
    "LCM",
    "LEFT",
    "LEFTB",
    "LEN",
    "LENB",
    "LET",
    "LINEST",
    "LN",
    "LOG",
    "LOG10",
    "LOGEST",
    "LOGINV",
    "LOGNORM.DIST",
    "LOGNORM.INV",
    "LOGNORMDIST",
    "LOOKUP",
    "LOWER",
    "MAKEARRAY",
    "MAP",
    "MATCH",
    "MAX",
    "MAXA",
    "MAXIFS",
    "MDETERM",
    "MDURATION",
    "MEDIAN",
    "MID",
    "MIDB",
    "MIN",
    "MINA",
    "MINIFS",
    "MINUTE",
    "MINVERSE",
    "MIRR",
    "MMULT",
    "MOD",
    "MODE",
    "MODE.MULT",
    "MODE.SNGL",
    "MONTH",
    "MROUND",
    "MULTINOMIAL",
    "MUNIT",
    "N",
    "NA",
    "NEGBINOM.DIST",
    "NEGBINOMDIST",
    "NETWORKDAYS",
    "NETWORKDAYS.INTL",
    "NOMINAL",
    "NORM.DIST",
    "NORM.INV",
    "NORM.S.DIST",
    "NORM.S.INV",
    "NORMDIST",
    "NORMINV",
    "NORMSDIST",
    "NORMSINV",
    "NOT",
    "NOW",
    "NPER",
    "NPV",
    "NUMBERVALUE",
    "OCT2BIN",
    "OCT2DEC",
    "OCT2HEX",
    "ODD",
    "ODDFPRICE",
    "ODDFYIELD",
    "ODDLPRICE",
    "ODDLYIELD",
    "OFFSET",
    "OR",
    "PDURATION",
    "PEARSON",
    "PERCENTILE",
    "PERCENTILE.EXC",
    "PERCENTILE.INC",
    "PERCENTOF",
    "PERCENTRANK",
    "PERCENTRANK.EXC",
    "PERCENTRANK.INC",
    "PERMUT",
    "PERMUTATIONA",
    "PHI",
    "PHONETIC",
    "PI",
    "PIVOTBY",
    "PMT",
    "POISSON",
    "POISSON.DIST",
    "POWER",
    "PPMT",
    "PRICE",
    "PRICEDISC",
    "PRICEMAT",
    "PROB",
    "PRODUCT",
    "PROPER",
    "PV",
    "QUARTILE",
    "QUARTILE.EXC",
    "QUARTILE.INC",
    "QUOTIENT",
    "RADIANS",
    "RAND",
    "RANDARRAY",
    "RANDBETWEEN",
    "RANK",
    "RANK.AVG",
    "RANK.EQ",
    "RATE",
    "RECEIVED",
    "REDUCE",
    "REGEXEXTRACT",
    "REGEXREPLACE",
    "REGEXTEST",
    "REGISTER.ID",
    "REPLACE",
    "REPLACEB",
    "REPT",
    "RIGHT",
    "RIGHTB",
    "ROMAN",
    "ROUND",
    "ROUNDDOWN",
    "ROUNDUP",
    "ROW",
    "ROWS",
    "RRI",
    "RSQ",
    "RTD",
    "SCAN",
    "SEARCH",
    "SEARCHB",
    "SEC",
    "SECH",
    "SECOND",
    "SEQUENCE",
    "SERIESSUM",
    "SHEET",
    "SHEETS",
    "SIGN",
    "SIN",
    "SINGLE",
    "SINH",
    "SKEW",
    "SKEW.P",
    "SLN",
    "SLOPE",
    "SMALL",
    "SORT",
    "SORTBY",
    "SQRT",
    "SQRTPI",
    "STANDARDIZE",
    "STDEV",
    "STDEV.P",
    "STDEV.S",
    "STDEVA",
    "STDEVP",
    "STDEVPA",
    "STEYX",
    "STOCKHISTORY",
    "SUBSTITUTE",
    "SUBTOTAL",
    "SUM",
    "SUMIF",
    "SUMIFS",
    "SUMPRODUCT",
    "SUMSQ",
    "SUMX2MY2",
    "SUMX2PY2",
    "SUMXMY2",
    "SWITCH",
    "SYD",
    "T",
    "T.DIST",
    "T.DIST.2T",
    "T.DIST.RT",
    "T.INV",
    "T.INV.2T",
    "T.TEST",
    "TAKE",
    "TAN",
    "TANH",
    "TBILLEQ",
    "TBILLPRICE",
    "TBILLYIELD",
    "TDIST",
    "TEXT",
    "TEXTAFTER",
    "TEXTBEFORE",
    "TEXTJOIN",
    "TEXTSPLIT",
    "TIME",
    "TIMEVALUE",
    "TINV",
    "TOCOL",
    "TODAY",
    "TOROW",
    "TRANSPOSE",
    "TREND",
    "TRIM",
    "TRIMMEAN",
    "TRIMRANGE",
    "TRUE",
    "TRUNC",
    "TTEST",
    "TYPE",
    "UNICHAR",
    "UNICODE",
    "UNIQUE",
    "UPPER",
    "VALUE",
    "VALUETOTEXT",
    "VAR",
    "VAR.P",
    "VAR.S",
    "VARA",
    "VARP",
    "VARPA",
    "VDB",
    "VLOOKUP",
    "VSTACK",
    "WEBSERVICE",
    "WEEKDAY",
    "WEEKNUM",
    "WEIBULL",
    "WEIBULL.DIST",
    "WORKDAY",
    "WORKDAY.INTL",
    "WRAPCOLS",
    "WRAPROWS",
    "XIRR",
    "XLOOKUP",
    "XMATCH",
    "XNPV",
    "XOR",
    "YEAR",
    "YEARFRAC",
    "YIELD",
    "YIELDDISC",
    "YIELDMAT",
    "Z.TEST",
    "ZTEST",
];

pub fn known_function(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    for p in [
        "_XLFN._XLWS.",
        "_XLFN.",
        "_XLWS.",
        "_XLL.",
        "_XLUDF.",
        "_XLPM.",
    ] {
        if up.starts_with(p) {
            return true;
        }
    }
    FUNCTIONS.contains(&up.as_str())
}

/// Functions whose dependencies cannot be resolved statically.
pub fn is_dynamic_function(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    let up = up.trim_start_matches("_XLFN.");
    matches!(up, "INDIRECT" | "OFFSET" | "INFO" | "CELL")
}

pub fn is_volatile_function(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    let up = up.trim_start_matches("_XLFN.");
    matches!(
        up,
        "NOW"
            | "TODAY"
            | "RAND"
            | "RANDBETWEEN"
            | "RANDARRAY"
            | "INDIRECT"
            | "OFFSET"
            | "INFO"
            | "CELL"
    )
}

/// Parsed structured-reference spec.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StructSpec {
    pub all: bool,
    pub data: bool,
    pub headers: bool,
    pub totals: bool,
    pub this_row: bool,
    /// (first, last) column names; None = whole table width.
    pub cols: Option<(String, String)>,
}

/// Parse `[Col]`, `[[#Data],[Col]]`, `[@Col]`, `[@[Col A]]`, `[[Col1]:[Col2]]`, `[#All]`, `[]`.
pub fn parse_struct_spec(spec: &str) -> Option<StructSpec> {
    let inner = spec.strip_prefix('[')?.strip_suffix(']')?;
    let mut out = StructSpec::default();
    let unesc = |s: &str| -> String {
        let mut r = String::new();
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c == '\'' {
                if let Some(n) = it.next() {
                    r.push(n);
                }
            } else {
                r.push(c);
            }
        }
        r.trim().to_string()
    };
    let set_item = |item: &str, out: &mut StructSpec| -> bool {
        match item.to_ascii_lowercase().as_str() {
            "#all" => out.all = true,
            "#data" => out.data = true,
            "#headers" => out.headers = true,
            "#totals" => out.totals = true,
            "#this row" | "@" => out.this_row = true,
            _ => return false,
        }
        true
    };
    let inner_t = inner.trim();
    if inner_t.is_empty() {
        return Some(out);
    }
    if !inner_t.starts_with('[') {
        // single item: Col, #Data, @Col, @[Col]
        if let Some(rest) = inner_t.strip_prefix('@') {
            out.this_row = true;
            let rest = rest.trim();
            if rest.is_empty() {
                return Some(out);
            }
            let name = if rest.starts_with('[') {
                let c = match_bracket(rest, 0)?;
                unesc(&rest[1..c])
            } else {
                unesc(rest)
            };
            out.cols = Some((name.clone(), name));
            return Some(out);
        }
        if set_item(inner_t, &mut out) {
            return Some(out);
        }
        let n = unesc(inner_t);
        out.cols = Some((n.clone(), n));
        return Some(out);
    }
    // list of [..] items separated by ',' or ':'
    let mut i = 0;
    let b = inner.as_bytes();
    let mut names: Vec<String> = vec![];
    while i < b.len() {
        match b[i] {
            b'[' => {
                let c = match_bracket(inner, i)?;
                let item = &inner[i + 1..c];
                if !set_item(item.trim(), &mut out) {
                    names.push(unesc(item));
                }
                i = c + 1;
            }
            b'@' => {
                out.this_row = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    match names.len() {
        0 => {}
        1 => out.cols = Some((names[0].clone(), names[0].clone())),
        _ => out.cols = Some((names[0].clone(), names[names.len() - 1].clone())),
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(f: &str) -> Vec<String> {
        tokenize(f)
            .iter()
            .map(|t| match &t.kind {
                TokKind::Ref { sheet, area } => format!(
                    "R({}|{})",
                    sheet.as_ref().map(|s| s.first.clone()).unwrap_or_default(),
                    area.as_ref().map(|a| a.text()).unwrap_or("#REF!".into())
                ),
                TokKind::Func(n) => format!("F({n})"),
                TokKind::Name { name, .. } => format!("N({name})"),
                TokKind::Struct { table, spec } => {
                    format!("S({}{spec})", table.clone().unwrap_or_default())
                }
                TokKind::Str => "STR".into(),
                TokKind::Error(e) => format!("E({e})"),
                _ => f[t.start..t.end].to_string(),
            })
            .collect()
    }

    #[test]
    fn tokenizes_refs() {
        assert_eq!(kinds("SUM(B2:E2)"), ["F(SUM)", "(", "R(|B2:E2)", ")"]);
        assert_eq!(kinds("'Q3 Model'!$B$4*2"), ["R(Q3 Model|$B$4)", "*", "2"]);
        assert_eq!(kinds("Drivers!$B$4"), ["R(Drivers|$B$4)"]);
        assert_eq!(
            kinds("SUM(C:C,3:3)"),
            ["F(SUM)", "(", "R(|C:C)", ",", "R(|3:3)", ")"]
        );
        assert_eq!(kinds("LOG10(A1)"), ["F(LOG10)", "(", "R(|A1)", ")"]);
        assert_eq!(kinds("\"A1\"&B1"), ["STR", "&", "R(|B1)"]);
        assert_eq!(
            kinds("SUM(#REF!,1)"),
            ["F(SUM)", "(", "E(#REF!)", ",", "1", ")"]
        );
        assert_eq!(kinds("Sheet1!#REF!"), ["R(Sheet1|#REF!)"]);
        assert_eq!(kinds("[@Amount]*2"), ["S([@Amount])", "*", "2"]);
        assert_eq!(
            kinds("SUM(T[[#Data],[Amount]])"),
            ["F(SUM)", "(", "S(T[[#Data],[Amount]])", ")"]
        );
        assert_eq!(kinds("TaxRate*Q3"), ["N(TaxRate)", "*", "R(|Q3)"]);
        assert_eq!(kinds("1.5E+3+A1"), ["1.5E+3", "+", "R(|A1)"]);
        assert_eq!(kinds("Sheet1:Sheet3!A1"), ["R(Sheet1|A1)"]);
        assert_eq!(kinds("[1]Ext!A1"), ["R(Ext|A1)"]);
        assert_eq!(kinds("_xlfn.XLOOKUP(A1,B:B,C:C)").len(), 8);
        assert_eq!(kinds("'Bob''s'!A1"), ["R(Bob's|A1)"]);
        assert_eq!(kinds("TRUE"), ["TRUE"]);
    }

    #[test]
    fn translate_relative() {
        assert_eq!(translate("A2*2+$B$1+B$1+$C2", 3, 1), "B5*2+$B$1+C$1+$C5");
        assert_eq!(translate("SUM(A1:A3)", -1, 0), "SUM(#REF!)");
        assert_eq!(translate("[@Amount]*2", 1, 0), "[@Amount]*2");
    }

    #[test]
    fn struct_specs() {
        let s = parse_struct_spec("[[#Data],[Amount]]").unwrap();
        assert!(s.data);
        assert_eq!(s.cols, Some(("Amount".into(), "Amount".into())));
        let s = parse_struct_spec("[@[Col A]]").unwrap();
        assert!(s.this_row);
        assert_eq!(s.cols, Some(("Col A".into(), "Col A".into())));
        let s = parse_struct_spec("[[Amount]:[Annualized]]").unwrap();
        assert_eq!(s.cols, Some(("Amount".into(), "Annualized".into())));
        assert!(known_function("sum"));
        assert!(!known_function("SUL"));
    }
}
