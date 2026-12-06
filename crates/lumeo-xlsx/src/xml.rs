//! Span-preserving XML scanning on top of quick-xml.
//!
//! Every rewrite in this crate works on byte spans of the original part text:
//! quick-xml produces the event stream, we remember where each event starts and
//! ends, and a [`Splicer`] copies the original bytes verbatim except for the
//! spans we deliberately replace. Unknown elements, `extLst`, namespaces,
//! `mc:Ignorable` content, whitespace and attribute order therefore survive.

use lumeo_core::{Refusal, RefusalKind, Result};
use quick_xml::events::Event;
use quick_xml::Reader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum K {
    Start,
    End,
    Empty,
    Text,
    Other,
}

#[derive(Debug, Clone)]
pub struct Ev {
    pub kind: K,
    pub start: usize,
    pub end: usize,
    /// Index of the matching End event for Start; self for everything else.
    pub close: usize,
    /// Byte range of the qualified name inside the source text.
    name_s: usize,
    name_e: usize,
}

impl Ev {
    pub fn name<'a>(&self, src: &'a str) -> &'a str {
        &src[self.name_s..self.name_e]
    }
    pub fn local<'a>(&self, src: &'a str) -> &'a str {
        let n = self.name(src);
        match n.rfind(':') {
            Some(i) => &n[i + 1..],
            None => n,
        }
    }
    pub fn raw<'a>(&self, src: &'a str) -> &'a str {
        &src[self.start..self.end]
    }
    pub fn is_open(&self) -> bool {
        matches!(self.kind, K::Start | K::Empty)
    }
}

/// Scanned document: events with spans and matching indices.
pub struct Doc<'a> {
    pub src: &'a str,
    pub evs: Vec<Ev>,
}

impl<'a> Doc<'a> {
    pub fn parse(src: &'a str, part: &str) -> Result<Self> {
        let evs = scan(src).map_err(|e| {
            Refusal::new(RefusalKind::InvalidXml, format!("could not parse XML: {e}")).at(part)
        })?;
        Ok(Doc { src, evs })
    }
    /// Span of the whole element starting at event `i`.
    pub fn span(&self, i: usize) -> (usize, usize) {
        let e = &self.evs[i];
        (e.start, self.evs[e.close].end)
    }
    /// Raw text between a Start tag and its End tag (empty for Empty).
    pub fn inner_range(&self, i: usize) -> (usize, usize) {
        let e = &self.evs[i];
        if e.kind == K::Start {
            (e.end, self.evs[e.close].start)
        } else {
            (e.end, e.end)
        }
    }
    pub fn inner_raw(&self, i: usize) -> &'a str {
        let (a, b) = self.inner_range(i);
        &self.src[a..b]
    }
    /// Unescaped text content of element `i` (all descendant text).
    pub fn text(&self, i: usize) -> String {
        let e = &self.evs[i];
        if e.kind != K::Start {
            return String::new();
        }
        let mut s = String::new();
        for j in i + 1..e.close {
            if self.evs[j].kind == K::Text {
                s.push_str(&unescape(self.evs[j].raw(self.src)));
            }
        }
        s
    }
    pub fn local(&self, i: usize) -> &'a str {
        self.evs[i].local(self.src)
    }
    pub fn name(&self, i: usize) -> &'a str {
        self.evs[i].name(self.src)
    }
    pub fn raw(&self, i: usize) -> &'a str {
        self.evs[i].raw(self.src)
    }
    pub fn attr(&self, i: usize, name: &str) -> Option<String> {
        get_attr(self.raw(i), name)
    }
    /// Indices of direct child elements of `i`.
    pub fn children(&self, i: usize) -> Vec<usize> {
        let e = &self.evs[i];
        let mut out = vec![];
        if e.kind != K::Start {
            return out;
        }
        let mut j = i + 1;
        while j < e.close {
            let ev = &self.evs[j];
            if ev.is_open() {
                out.push(j);
                j = ev.close + 1;
            } else {
                j += 1;
            }
        }
        out
    }
    /// First direct child with local name.
    pub fn child(&self, i: usize, local: &str) -> Option<usize> {
        self.children(i)
            .into_iter()
            .find(|&c| self.local(c) == local)
    }
    /// All open-element indices (any depth) with local name.
    pub fn find_all(&self, local: &str) -> Vec<usize> {
        (0..self.evs.len())
            .filter(|&i| self.evs[i].is_open() && self.local(i) == local)
            .collect()
    }
    pub fn find_first(&self, local: &str) -> Option<usize> {
        (0..self.evs.len()).find(|&i| self.evs[i].is_open() && self.local(i) == local)
    }
    /// Root element index.
    pub fn root(&self) -> Option<usize> {
        (0..self.evs.len()).find(|&i| self.evs[i].is_open())
    }
    /// Namespace prefix of element `i` ("" or "x:").
    pub fn prefix(&self, i: usize) -> &'a str {
        let n = self.name(i);
        match n.rfind(':') {
            Some(p) => &n[..p + 1],
            None => "",
        }
    }
}

fn scan(src: &str) -> std::result::Result<Vec<Ev>, String> {
    let mut reader = Reader::from_str(src);
    reader.config_mut().check_end_names = true;
    reader.config_mut().trim_text(false);
    let mut evs: Vec<Ev> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    loop {
        let start = reader.buffer_position() as usize;
        let ev = reader
            .read_event()
            .map_err(|e| format!("at byte {}: {e}", reader.error_position()))?;
        let end = reader.buffer_position() as usize;
        let kind = match ev {
            Event::Start(_) => K::Start,
            Event::End(_) => K::End,
            Event::Empty(_) => K::Empty,
            Event::Text(_) | Event::GeneralRef(_) | Event::CData(_) => K::Text,
            Event::Eof => break,
            _ => K::Other,
        };
        let (name_s, name_e) = match kind {
            K::Start | K::Empty => {
                let s = start + 1;
                let rest = &src[s..end];
                let len = rest
                    .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
                    .unwrap_or(rest.len());
                (s, s + len)
            }
            K::End => {
                let s = start + 2;
                let rest = &src[s..end];
                let len = rest
                    .find(|c: char| c.is_whitespace() || c == '>')
                    .unwrap_or(rest.len());
                (s, s + len)
            }
            _ => (start, start),
        };
        let idx = evs.len();
        // CData raw text should not be unescaped; treat as Other for safety in text().
        let kind = if matches!(ev, Event::CData(_)) {
            K::Other
        } else {
            kind
        };
        evs.push(Ev {
            kind,
            start,
            end,
            close: idx,
            name_s,
            name_e,
        });
        match kind {
            K::Start => stack.push(idx),
            K::End => {
                let open = stack.pop().ok_or("unbalanced end tag")?;
                evs[open].close = idx;
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(format!("{} unclosed element(s)", stack.len()));
    }
    Ok(evs)
}

pub fn unescape(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find(';') {
            Some(j) if j <= 10 => {
                let ent = &after[..j];
                let rep = match ent {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                        u32::from_str_radix(&ent[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                    }
                    _ if ent.starts_with('#') => {
                        ent[1..].parse::<u32>().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                match rep {
                    Some(c) => {
                        out.push(c);
                        rest = &after[j + 1..];
                    }
                    None => {
                        out.push('&');
                        rest = after;
                    }
                }
            }
            _ => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn esc_text(s: &str) -> String {
    lumeo_core::xml::escape_text(s)
}

pub fn esc_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// One attribute inside a raw tag, with byte offsets relative to the tag.
#[derive(Debug, Clone)]
pub struct RawAttr {
    pub name_s: usize,
    pub name_e: usize,
    pub val_s: usize,
    pub val_e: usize,
    pub quote: char,
}

pub fn attrs(tag: &str) -> Vec<RawAttr> {
    let b = tag.as_bytes();
    let mut out = vec![];
    let mut i = 1;
    // skip name
    while i < b.len() && !(b[i] as char).is_whitespace() && b[i] != b'/' && b[i] != b'>' {
        i += 1;
    }
    loop {
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
        if i >= b.len() || b[i] == b'/' || b[i] == b'>' || b[i] == b'?' {
            break;
        }
        let ns = i;
        while i < b.len() && b[i] != b'=' && !(b[i] as char).is_whitespace() {
            i += 1;
        }
        let ne = i;
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            break;
        }
        i += 1;
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let q = b[i];
        if q != b'"' && q != b'\'' {
            break;
        }
        i += 1;
        let vs = i;
        while i < b.len() && b[i] != q {
            i += 1;
        }
        let ve = i;
        i += 1;
        out.push(RawAttr {
            name_s: ns,
            name_e: ne,
            val_s: vs,
            val_e: ve,
            quote: q as char,
        });
    }
    out
}

pub fn get_attr(tag: &str, name: &str) -> Option<String> {
    attrs(tag)
        .into_iter()
        .find(|a| &tag[a.name_s..a.name_e] == name)
        .map(|a| unescape(&tag[a.val_s..a.val_e]))
}

/// Attribute names in order.
pub fn attr_list(tag: &str) -> Vec<(String, String)> {
    attrs(tag)
        .into_iter()
        .map(|a| {
            (
                tag[a.name_s..a.name_e].to_string(),
                unescape(&tag[a.val_s..a.val_e]),
            )
        })
        .collect()
}

/// Set (or append) an attribute in a raw start/empty tag, keeping everything else.
pub fn set_attr(tag: &str, name: &str, value: &str) -> String {
    let list = attrs(tag);
    if let Some(a) = list.iter().find(|a| &tag[a.name_s..a.name_e] == name) {
        let v = if a.quote == '\'' {
            esc_attr(value).replace('\'', "&apos;")
        } else {
            esc_attr(value)
        };
        return format!("{}{}{}", &tag[..a.val_s], v, &tag[a.val_e..]);
    }
    let insert_at = if tag.ends_with("/>") {
        // keep a space before "/>" if present
        let base = tag.len() - 2;
        tag[..base].trim_end().len()
    } else {
        tag.len() - 1
    };
    format!(
        "{} {}=\"{}\"{}",
        &tag[..insert_at],
        name,
        esc_attr(value),
        &tag[insert_at..]
    )
}

pub fn remove_attr(tag: &str, name: &str) -> String {
    let list = attrs(tag);
    if let Some(a) = list.iter().find(|a| &tag[a.name_s..a.name_e] == name) {
        let mut s = a.name_s;
        while s > 0 && (tag.as_bytes()[s - 1] as char).is_whitespace() {
            s -= 1;
        }
        let e = a.val_e + 1;
        return format!("{}{}", &tag[..s], &tag[e..]);
    }
    tag.to_string()
}

/// Turn `<x a="1"/>` into `<x a="1">`.
pub fn open_of_empty(tag: &str) -> String {
    let t = tag.trim_end_matches('>').trim_end_matches('/').trim_end();
    format!("{t}>")
}

/// Copies the source verbatim except for explicitly replaced spans.
/// Edits must be issued in increasing, non-overlapping order.
pub struct Splicer<'a> {
    src: &'a str,
    out: String,
    cursor: usize,
    pub changed: bool,
}

impl<'a> Splicer<'a> {
    pub fn new(src: &'a str) -> Self {
        Self {
            src,
            out: String::with_capacity(src.len() + 256),
            cursor: 0,
            changed: false,
        }
    }
    pub fn replace(&mut self, a: usize, b: usize, with: &str) {
        debug_assert!(a >= self.cursor && b >= a);
        let a = a.max(self.cursor);
        self.out.push_str(&self.src[self.cursor..a]);
        self.out.push_str(with);
        if &self.src[a..b.max(a)] != with {
            self.changed = true;
        }
        self.cursor = b.max(a);
    }
    pub fn insert(&mut self, at: usize, with: &str) {
        if with.is_empty() {
            return;
        }
        self.replace(at, at, with);
        self.changed = true;
    }
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    pub fn finish(mut self) -> String {
        self.out.push_str(&self.src[self.cursor..]);
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attr_edit_preserves_order_and_quotes() {
        let t = r#"<c r="B2" s='3' t="n">"#;
        assert_eq!(get_attr(t, "s").as_deref(), Some("3"));
        assert_eq!(set_attr(t, "r", "B3"), r#"<c r="B3" s='3' t="n">"#);
        assert_eq!(remove_attr(t, "t"), r#"<c r="B2" s='3'>"#);
        assert_eq!(set_attr("<c r=\"A1\"/>", "s", "2"), "<c r=\"A1\" s=\"2\"/>");
        assert_eq!(
            set_attr("<c r=\"A1\" />", "s", "2"),
            "<c r=\"A1\" s=\"2\" />"
        );
        assert_eq!(open_of_empty("<row r=\"2\" />"), "<row r=\"2\">");
    }

    #[test]
    fn scan_spans_roundtrip() {
        let x = r#"<?xml version="1.0"?><a xmlns:x="u"><x:b k="&amp;">t &lt; 1</x:b><!-- c --><e/></a>"#;
        let d = Doc::parse(x, "t").unwrap();
        let b = d.find_first("b").unwrap();
        assert_eq!(d.text(b), "t < 1");
        assert_eq!(d.attr(b, "k").as_deref(), Some("&"));
        assert_eq!(d.name(b), "x:b");
        let mut s = Splicer::new(x);
        let (a, z) = d.inner_range(b);
        s.replace(a, z, "zz");
        assert_eq!(
            s.finish(),
            x.replace("t &lt; 1", "zz"),
            "only the text changed"
        );
    }
}
