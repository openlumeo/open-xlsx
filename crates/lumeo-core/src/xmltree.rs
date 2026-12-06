//! A small lossless XML tree for parts that are edited structurally (docx).
//!
//! Serializing an unmodified tree returns the source text byte for byte:
//! every start tag, end tag, text node, comment and processing instruction
//! keeps its original spelling (attribute order, quotes, whitespace inside
//! tags, entity spelling, prefixes, namespace declarations). An edit touches
//! only what it touches: a tag is re-spelled only when its own attributes
//! change, and new nodes are written in the conventional form.
//!
//! Nodes live in an arena and are addressed by [`NodeId`], so callers can
//! split, wrap, move and clone subtrees without fighting the borrow checker.
//! Element and attribute names are resolved against the in-scope namespace
//! declarations at parse time and classified by a caller-supplied function
//! (`fn(&str) -> u8`), so "is this `w:p`?" is a byte compare whatever prefix
//! the file uses.
//!
//! DTDs are refused (no entity expansion); depth is capped.

use crate::xml::{escape_attr, escape_text};

/// Namespace class of names without a namespace.
pub const NS_NONE: u8 = 0;
/// Namespace class a classifier returns for URIs it does not know.
pub const NS_OTHER: u8 = 255;
/// The `xml:` namespace (`xml:space`), whatever the classifier says.
pub const NS_XML: u8 = 254;

const XML_URI: &str = "http://www.w3.org/XML/1998/namespace";
const MAX_DEPTH: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u32);

impl NodeId {
    fn ix(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone)]
pub struct Attr {
    /// Qualified name as written (`w:val`, `xmlns:w`).
    pub name: String,
    /// Value as written between the quotes (still escaped).
    raw: String,
    quote: char,
    /// Namespace class of the attribute (prefixed attributes only; an
    /// unprefixed attribute is [`NS_NONE`]).
    pub ns: u8,
}

impl Attr {
    pub fn local(&self) -> &str {
        local_of(&self.name)
    }
    pub fn value(&self) -> String {
        unescape(&self.raw)
    }
}

#[derive(Debug, Clone)]
pub struct Element {
    /// Qualified name as written (`w:p`).
    pub name: String,
    pub ns: u8,
    pub attrs: Vec<Attr>,
    /// Original start tag; `None` once the attributes changed (or for new nodes).
    raw_open: Option<Box<str>>,
    /// Original end tag (`</w:p>`), when it was not the plain spelling.
    raw_close: Option<Box<str>>,
    self_closing: bool,
}

impl Element {
    pub fn local(&self) -> &str {
        local_of(&self.name)
    }
    pub fn prefix(&self) -> &str {
        match self.name.find(':') {
            Some(i) => &self.name[..i],
            None => "",
        }
    }
}

#[derive(Debug, Clone)]
enum Kind {
    /// The document itself: prolog, root element, trailing misc.
    Document,
    Element(Element),
    /// Character data as written (escaped).
    Text(String),
    /// `<![CDATA[...]]>` as written.
    CData(String),
    /// Comment, processing instruction or XML declaration, as written.
    Raw(String),
}

#[derive(Debug, Clone)]
struct Node {
    kind: Kind,
    parent: Option<NodeId>,
    children: Vec<NodeId>,
}

/// A parsed XML part. Cheap enough to clone for dry runs (one `Vec`).
#[derive(Debug, Clone)]
pub struct XmlDoc {
    nodes: Vec<Node>,
    classify: fn(&str) -> u8,
}

fn local_of(name: &str) -> &str {
    match name.find(':') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

/// Resolve the five predefined entities and numeric character references.
/// Anything else is left as written.
pub fn unescape(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find(';').filter(|&e| e <= 12) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let ent = &tail[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent
                .strip_prefix("#x")
                .or_else(|| ent.strip_prefix("#X"))
                .map(|h| u32::from_str_radix(h, 16).ok())
                .unwrap_or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn is_name_char(c: char) -> bool {
    !(c.is_whitespace() || matches!(c, '<' | '>' | '/' | '=' | '"' | '\'' | '&'))
}

struct Scope {
    /// (prefix, class) declarations made by one element.
    decls: Vec<(String, u8)>,
}

fn resolve(scopes: &[Scope], prefix: &str) -> u8 {
    if prefix == "xml" {
        return NS_XML;
    }
    for s in scopes.iter().rev() {
        for (p, class) in s.decls.iter().rev() {
            if p == prefix {
                return *class;
            }
        }
    }
    if prefix.is_empty() {
        NS_NONE
    } else {
        NS_OTHER
    }
}

impl XmlDoc {
    /// Parse `src`. `classify` maps a namespace URI to a caller-defined class
    /// (return [`NS_OTHER`] for unknown URIs; never 0 or 254).
    pub fn parse(src: &str, classify: fn(&str) -> u8) -> Result<XmlDoc, String> {
        let mut doc = XmlDoc {
            nodes: vec![Node {
                kind: Kind::Document,
                parent: None,
                children: vec![],
            }],
            classify,
        };
        let root = NodeId(0);
        let mut stack: Vec<NodeId> = vec![root];
        let mut scopes: Vec<Scope> = vec![];
        let mut seen_root = false;
        let bytes = src.as_bytes();
        let mut i = 0usize;
        while i < src.len() {
            let parent = *stack.last().expect("stack is never empty");
            if bytes[i] != b'<' {
                let end = src[i..].find('<').map_or(src.len(), |e| i + e);
                let text = &src[i..end];
                if stack.len() == 1 && !text.trim().is_empty() {
                    return Err(format!("text outside the root element at byte {i}"));
                }
                doc.push(parent, Kind::Text(text.to_string()));
                i = end;
                continue;
            }
            let rest = &src[i..];
            if rest.starts_with("<!--") {
                let end = rest
                    .find("-->")
                    .ok_or_else(|| format!("unterminated comment at byte {i}"))?
                    + 3;
                doc.push(parent, Kind::Raw(rest[..end].to_string()));
                i += end;
            } else if rest.starts_with("<![CDATA[") {
                let end = rest
                    .find("]]>")
                    .ok_or_else(|| format!("unterminated CDATA at byte {i}"))?
                    + 3;
                if stack.len() == 1 {
                    return Err(format!("CDATA outside the root element at byte {i}"));
                }
                doc.push(parent, Kind::CData(rest[..end].to_string()));
                i += end;
            } else if rest.starts_with("<?") {
                let end = rest
                    .find("?>")
                    .ok_or_else(|| format!("unterminated processing instruction at byte {i}"))?
                    + 2;
                doc.push(parent, Kind::Raw(rest[..end].to_string()));
                i += end;
            } else if rest.starts_with("<!") {
                return Err(format!(
                    "DTD or entity declaration at byte {i}: not allowed in Office parts"
                ));
            } else if rest.starts_with("</") {
                let end = rest
                    .find('>')
                    .ok_or_else(|| format!("unterminated end tag at byte {i}"))?
                    + 1;
                let name = rest[2..end - 1].trim_end();
                if stack.len() == 1 {
                    return Err(format!("unexpected end tag </{name}> at byte {i}"));
                }
                let open = doc.el(parent).name.clone();
                if open != name {
                    return Err(format!(
                        "end tag </{name}> at byte {i} does not match <{open}>"
                    ));
                }
                if name.len() + 3 != end {
                    // `</w:p >`: keep the spelling
                    if let Kind::Element(e) = &mut doc.nodes[parent.ix()].kind {
                        e.raw_close = Some(rest[..end].into());
                    }
                }
                stack.pop();
                scopes.pop();
                i += end;
            } else {
                // start tag
                let (el, len, decls) = parse_start_tag(rest, i)?;
                if stack.len() == 1 {
                    if seen_root {
                        return Err(format!("a second root element at byte {i}"));
                    }
                    seen_root = true;
                }
                if stack.len() > MAX_DEPTH {
                    return Err(format!("elements nested deeper than {MAX_DEPTH}"));
                }
                let mut el = el;
                let scope = Scope {
                    decls: decls
                        .into_iter()
                        .map(|(p, uri)| {
                            let class = if uri.is_empty() {
                                NS_NONE
                            } else if uri == XML_URI {
                                NS_XML
                            } else {
                                classify(&uri)
                            };
                            (p, class)
                        })
                        .collect(),
                };
                scopes.push(scope);
                el.ns = resolve(&scopes, el.prefix());
                for a in &mut el.attrs {
                    a.ns = match a.name.find(':') {
                        Some(c) if !a.name.starts_with("xmlns:") => resolve(&scopes, &a.name[..c]),
                        _ => NS_NONE,
                    };
                }
                let self_closing = el.self_closing;
                let id = doc.push(parent, Kind::Element(el));
                if self_closing {
                    scopes.pop();
                } else {
                    stack.push(id);
                }
                i += len;
            }
        }
        if stack.len() != 1 {
            let open = doc.el(*stack.last().expect("non-empty")).name.clone();
            return Err(format!("<{open}> is never closed"));
        }
        if !seen_root {
            return Err("no root element".into());
        }
        Ok(doc)
    }

    fn push(&mut self, parent: NodeId, kind: Kind) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node {
            kind,
            parent: Some(parent),
            children: vec![],
        });
        self.nodes[parent.ix()].children.push(id);
        id
    }

    fn alloc(&mut self, kind: Kind) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node {
            kind,
            parent: None,
            children: vec![],
        });
        id
    }

    // ------------------------------------------------------------ reading

    /// The document node (parent of the root element).
    pub fn document(&self) -> NodeId {
        NodeId(0)
    }

    pub fn root(&self) -> NodeId {
        self.nodes[0]
            .children
            .iter()
            .copied()
            .find(|&c| self.is_element(c))
            .expect("a parsed document has a root element")
    }

    pub fn is_element(&self, id: NodeId) -> bool {
        matches!(self.nodes[id.ix()].kind, Kind::Element(_))
    }

    pub fn is_text(&self, id: NodeId) -> bool {
        matches!(self.nodes[id.ix()].kind, Kind::Text(_) | Kind::CData(_))
    }

    /// The element at `id`. Panics when `id` is not an element.
    pub fn el(&self, id: NodeId) -> &Element {
        match &self.nodes[id.ix()].kind {
            Kind::Element(e) => e,
            other => panic!("node {} is not an element: {other:?}", id.0),
        }
    }

    pub fn try_el(&self, id: NodeId) -> Option<&Element> {
        match &self.nodes[id.ix()].kind {
            Kind::Element(e) => Some(e),
            _ => None,
        }
    }

    /// True when `id` is an element with this namespace class and local name.
    pub fn is(&self, id: NodeId, ns: u8, local: &str) -> bool {
        self.try_el(id)
            .is_some_and(|e| e.ns == ns && e.local() == local)
    }

    /// Local name of an element ("" for other nodes).
    pub fn local(&self, id: NodeId) -> &str {
        self.try_el(id).map_or("", |e| e.local())
    }

    pub fn ns(&self, id: NodeId) -> u8 {
        self.try_el(id).map_or(NS_NONE, |e| e.ns)
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id.ix()].parent
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.nodes[id.ix()].children
    }

    /// Child elements, in order.
    pub fn elements(&self, id: NodeId) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        self.nodes[id.ix()]
            .children
            .iter()
            .copied()
            .filter(|&c| self.is_element(c))
    }

    pub fn child(&self, id: NodeId, ns: u8, local: &str) -> Option<NodeId> {
        self.elements(id).find(|&c| self.is(c, ns, local))
    }

    /// Follow a path of child names in one namespace.
    pub fn path(&self, id: NodeId, ns: u8, locals: &[&str]) -> Option<NodeId> {
        let mut cur = id;
        for l in locals {
            cur = self.child(cur, ns, l)?;
        }
        Some(cur)
    }

    pub fn index_in_parent(&self, id: NodeId) -> Option<usize> {
        let p = self.parent(id)?;
        self.children(p).iter().position(|&c| c == id)
    }

    /// Ancestors from the parent up to (not including) the document node.
    pub fn ancestors(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = vec![];
        let mut cur = self.parent(id);
        while let Some(p) = cur {
            if p == self.document() {
                break;
            }
            out.push(p);
            cur = self.parent(p);
        }
        out
    }

    /// Nearest ancestor (not `id` itself) with this name.
    pub fn ancestor(&self, id: NodeId, ns: u8, local: &str) -> Option<NodeId> {
        self.ancestors(id)
            .into_iter()
            .find(|&a| self.is(a, ns, local))
    }

    pub fn is_ancestor_or_self(&self, anc: NodeId, id: NodeId) -> bool {
        let mut cur = Some(id);
        while let Some(c) = cur {
            if c == anc {
                return true;
            }
            cur = self.parent(c);
        }
        false
    }

    /// Element descendants of `id` in document order (not `id` itself).
    /// Subtrees for which `skip` returns true are not entered (the element
    /// itself is not yielded either).
    pub fn descendants_filtered(
        &self,
        id: NodeId,
        skip: &dyn Fn(&XmlDoc, NodeId) -> bool,
    ) -> Vec<NodeId> {
        let mut out = vec![];
        let mut stack: Vec<NodeId> = self.children(id).iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            if !self.is_element(n) || skip(self, n) {
                continue;
            }
            out.push(n);
            stack.extend(self.children(n).iter().rev().copied());
        }
        out
    }

    pub fn descendants(&self, id: NodeId) -> Vec<NodeId> {
        self.descendants_filtered(id, &|_, _| false)
    }

    /// Attribute by namespace class and local name, unescaped.
    pub fn attr(&self, id: NodeId, ns: u8, local: &str) -> Option<String> {
        self.try_el(id)?
            .attrs
            .iter()
            .find(|a| a.ns == ns && a.local() == local && !a.name.starts_with("xmlns"))
            .map(|a| a.value())
    }

    /// Attribute by its qualified name as written.
    pub fn attr_q(&self, id: NodeId, qname: &str) -> Option<String> {
        self.try_el(id)?
            .attrs
            .iter()
            .find(|a| a.name == qname)
            .map(|a| a.value())
    }

    /// Unescaped character data directly inside `id` (not descendants).
    pub fn own_text(&self, id: NodeId) -> String {
        let mut s = String::new();
        for &c in self.children(id) {
            match &self.nodes[c.ix()].kind {
                Kind::Text(t) => s.push_str(&unescape(t)),
                Kind::CData(t) => s.push_str(&t[9..t.len() - 3]),
                _ => {}
            }
        }
        s
    }

    /// The prefix bound to a namespace class at `at`: the prefix of the
    /// nearest element (from `at` upwards) that is itself in that class, or
    /// that declares it. `Some("")` is the default namespace. Works for a
    /// detached element whose own name is in the class.
    pub fn prefix_for(&self, at: NodeId, ns: u8) -> Option<String> {
        let mut cur = Some(at);
        while let Some(c) = cur {
            if let Some(e) = self.try_el(c) {
                if e.ns == ns && ns != NS_NONE {
                    return Some(e.prefix().to_string());
                }
                for a in &e.attrs {
                    let prefix = if a.name == "xmlns" {
                        Some("")
                    } else {
                        a.name.strip_prefix("xmlns:")
                    };
                    if let Some(p) = prefix {
                        let uri = a.value();
                        let class = if uri == XML_URI {
                            NS_XML
                        } else {
                            (self.classify)(&uri)
                        };
                        if class == ns && !uri.is_empty() {
                            return Some(p.to_string());
                        }
                    }
                }
            }
            cur = self.parent(c);
        }
        None
    }

    // ------------------------------------------------------------ building

    /// A new detached element named `prefix:local` where the prefix is the
    /// one bound to `ns` at `context` (where the element will be inserted).
    /// Falls back to `fallback_prefix` when the namespace is not declared
    /// there (the caller must then declare it).
    pub fn new_element(
        &mut self,
        context: NodeId,
        ns: u8,
        local: &str,
        fallback_prefix: &str,
    ) -> NodeId {
        let prefix = self
            .prefix_for(context, ns)
            .unwrap_or_else(|| fallback_prefix.to_string());
        let name = if prefix.is_empty() {
            local.to_string()
        } else {
            format!("{prefix}:{local}")
        };
        self.alloc(Kind::Element(Element {
            name,
            ns,
            attrs: vec![],
            raw_open: None,
            raw_close: None,
            self_closing: true,
        }))
    }

    /// A new detached element with a literal qualified name and class.
    pub fn new_element_q(&mut self, qname: &str, ns: u8) -> NodeId {
        self.alloc(Kind::Element(Element {
            name: qname.to_string(),
            ns,
            attrs: vec![],
            raw_open: None,
            raw_close: None,
            self_closing: true,
        }))
    }

    pub fn new_text(&mut self, text: &str) -> NodeId {
        self.alloc(Kind::Text(escape_text(text)))
    }

    /// Set (or add) an attribute by qualified name. The attribute's class is
    /// `ns` (use [`NS_NONE`] for unprefixed attributes).
    pub fn set_attr_q(&mut self, id: NodeId, qname: &str, ns: u8, value: &str) {
        let Kind::Element(e) = &mut self.nodes[id.ix()].kind else {
            return;
        };
        let raw = escape_attr(value);
        match e.attrs.iter_mut().find(|a| a.name == qname) {
            Some(a) => {
                if a.value() == value {
                    return;
                }
                a.raw = raw;
                a.quote = '"';
            }
            None => e.attrs.push(Attr {
                name: qname.to_string(),
                raw,
                quote: '"',
                ns,
            }),
        }
        e.raw_open = None;
    }

    /// Set (or add) an attribute in namespace class `ns`, spelled with the
    /// prefix an existing attribute of that class uses, else the prefix bound
    /// at `id`, else `fallback_prefix`.
    pub fn set_attr(
        &mut self,
        id: NodeId,
        ns: u8,
        local: &str,
        fallback_prefix: &str,
        value: &str,
    ) {
        let existing = self.try_el(id).and_then(|e| {
            e.attrs
                .iter()
                .find(|a| a.ns == ns && a.local() == local && !a.name.starts_with("xmlns"))
                .map(|a| a.name.clone())
        });
        let qname = match existing {
            Some(q) => q,
            None if ns == NS_NONE => local.to_string(),
            None => {
                let own = self
                    .try_el(id)
                    .filter(|e| e.ns == ns && !e.prefix().is_empty());
                let prefix = match own {
                    Some(e) => e.prefix().to_string(),
                    None => self
                        .prefix_for(id, ns)
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| fallback_prefix.to_string()),
                };
                format!("{prefix}:{local}")
            }
        };
        self.set_attr_q(id, &qname, ns, value);
    }

    pub fn remove_attr(&mut self, id: NodeId, ns: u8, local: &str) -> bool {
        let Kind::Element(e) = &mut self.nodes[id.ix()].kind else {
            return false;
        };
        let before = e.attrs.len();
        e.attrs
            .retain(|a| !(a.ns == ns && a.local() == local && !a.name.starts_with("xmlns")));
        if e.attrs.len() != before {
            e.raw_open = None;
            true
        } else {
            false
        }
    }

    /// Replace the character data of `id` with `text` (drops child nodes).
    pub fn set_text(&mut self, id: NodeId, text: &str) {
        for c in std::mem::take(&mut self.nodes[id.ix()].children) {
            self.nodes[c.ix()].parent = None;
        }
        if !text.is_empty() {
            let t = self.new_text(text);
            self.append(id, t);
        }
    }

    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        let at = self.nodes[parent.ix()].children.len();
        self.insert(parent, at, child);
    }

    /// Insert a detached node as child number `index` of `parent`.
    pub fn insert(&mut self, parent: NodeId, index: usize, child: NodeId) {
        debug_assert!(self.nodes[child.ix()].parent.is_none(), "node is attached");
        let index = index.min(self.nodes[parent.ix()].children.len());
        self.nodes[parent.ix()].children.insert(index, child);
        self.nodes[child.ix()].parent = Some(parent);
    }

    pub fn insert_before(&mut self, sibling: NodeId, node: NodeId) {
        let parent = self.parent(sibling).expect("sibling is attached");
        let at = self.index_in_parent(sibling).expect("sibling is attached");
        self.insert(parent, at, node);
    }

    pub fn insert_after(&mut self, sibling: NodeId, node: NodeId) {
        let parent = self.parent(sibling).expect("sibling is attached");
        let at = self.index_in_parent(sibling).expect("sibling is attached");
        self.insert(parent, at + 1, node);
    }

    /// Remove a node (and its subtree) from its parent. The node stays
    /// usable and can be inserted elsewhere.
    pub fn detach(&mut self, id: NodeId) {
        if let Some(p) = self.nodes[id.ix()].parent.take() {
            self.nodes[p.ix()].children.retain(|&c| c != id);
        }
    }

    /// Put `wrapper` (detached, empty) where `first` is and move the sibling
    /// run `first..=last` into it.
    pub fn wrap(&mut self, first: NodeId, last: NodeId, wrapper: NodeId) {
        let parent = self.parent(first).expect("first is attached");
        let a = self.index_in_parent(first).expect("attached");
        let b = self.index_in_parent(last).expect("attached");
        debug_assert_eq!(self.parent(last), Some(parent));
        let moved: Vec<NodeId> = self.nodes[parent.ix()].children.drain(a..=b).collect();
        for &m in &moved {
            self.nodes[m.ix()].parent = Some(wrapper);
        }
        self.nodes[wrapper.ix()].children.extend(moved);
        self.insert(parent, a, wrapper);
    }

    /// Replace `id` by its children (in place) and detach it.
    pub fn unwrap(&mut self, id: NodeId) {
        let Some(parent) = self.parent(id) else {
            return;
        };
        let at = self.index_in_parent(id).expect("attached");
        let kids = std::mem::take(&mut self.nodes[id.ix()].children);
        for &k in &kids {
            self.nodes[k.ix()].parent = Some(parent);
        }
        let siblings = &mut self.nodes[parent.ix()].children;
        siblings.splice(at..=at, kids);
        self.nodes[id.ix()].parent = None;
    }

    /// Deep copy of a subtree, detached. Original spellings are kept.
    pub fn deep_clone(&mut self, id: NodeId) -> NodeId {
        let kind = self.nodes[id.ix()].kind.clone();
        let copy = self.alloc(kind);
        let kids: Vec<NodeId> = self.nodes[id.ix()].children.clone();
        for k in kids {
            let c = self.deep_clone(k);
            self.nodes[c.ix()].parent = Some(copy);
            self.nodes[copy.ix()].children.push(c);
        }
        copy
    }

    /// Copy of an element without its children, detached.
    pub fn shallow_clone(&mut self, id: NodeId) -> NodeId {
        let mut kind = self.nodes[id.ix()].kind.clone();
        if let Kind::Element(e) = &mut kind {
            // the copy may end up with or without children
            e.raw_close = None;
        }
        self.alloc(kind)
    }

    /// Rename an element (same namespace class), e.g. `w:t` -> `w:delText`.
    pub fn rename_local(&mut self, id: NodeId, local: &str) {
        if let Kind::Element(e) = &mut self.nodes[id.ix()].kind {
            let name = match e.name.find(':') {
                Some(i) => format!("{}:{local}", &e.name[..i]),
                None => local.to_string(),
            };
            e.name = name;
            e.raw_open = None;
            e.raw_close = None;
        }
    }

    // ------------------------------------------------------------ writing

    pub fn serialize(&self) -> String {
        let mut out = String::new();
        self.write(self.document(), &mut out);
        out
    }

    /// The XML text of one subtree.
    pub fn outer_xml(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.write(id, &mut out);
        out
    }

    /// The XML text of the children of `id`.
    pub fn inner_xml(&self, id: NodeId) -> String {
        let mut out = String::new();
        for &c in self.children(id) {
            self.write(c, &mut out);
        }
        out
    }

    fn write(&self, id: NodeId, out: &mut String) {
        let node = &self.nodes[id.ix()];
        match &node.kind {
            Kind::Document => {
                for &c in &node.children {
                    self.write(c, out);
                }
            }
            Kind::Text(t) | Kind::CData(t) | Kind::Raw(t) => out.push_str(t),
            Kind::Element(e) => {
                let empty = node.children.is_empty();
                // The original tag is reused when it still has the right
                // shape (self-closing or not) for the element's content.
                match &e.raw_open {
                    Some(raw) if e.self_closing == empty || !e.self_closing => {
                        out.push_str(raw);
                        if e.self_closing {
                            return;
                        }
                    }
                    Some(raw) => {
                        // was self-closing, now has children
                        let cut = raw.trim_end_matches('>').trim_end_matches('/');
                        out.push_str(cut.trim_end());
                        out.push('>');
                    }
                    None => {
                        out.push('<');
                        out.push_str(&e.name);
                        for a in &e.attrs {
                            out.push(' ');
                            out.push_str(&a.name);
                            out.push('=');
                            out.push(a.quote);
                            out.push_str(&a.raw);
                            out.push(a.quote);
                        }
                        if empty && e.self_closing {
                            out.push_str("/>");
                            return;
                        }
                        out.push('>');
                    }
                }
                for &c in &node.children {
                    self.write(c, out);
                }
                match &e.raw_close {
                    Some(raw) => out.push_str(raw),
                    None => {
                        out.push_str("</");
                        out.push_str(&e.name);
                        out.push('>');
                    }
                }
            }
        }
    }
}

type StartTag = (Element, usize, Vec<(String, String)>);

/// Parse a start tag at the beginning of `rest`. Returns the element, the
/// tag's byte length and its namespace declarations (prefix, uri).
fn parse_start_tag(rest: &str, at: usize) -> Result<StartTag, String> {
    let bad = |what: &str| format!("{what} in the tag at byte {at}");
    let mut chars = rest.char_indices().skip(1).peekable();
    let name_end = loop {
        match chars.peek() {
            Some(&(i, c)) if is_name_char(c) => {
                let _ = i;
                chars.next();
            }
            Some(&(i, _)) => break i,
            None => return Err(bad("unterminated start tag")),
        }
    };
    let name = &rest[1..name_end];
    if name.is_empty() {
        return Err(bad("missing element name"));
    }
    let mut attrs: Vec<Attr> = vec![];
    let mut decls = vec![];
    let mut self_closing = false;
    let end;
    loop {
        // skip whitespace
        while matches!(chars.peek(), Some(&(_, c)) if c.is_whitespace()) {
            chars.next();
        }
        match chars.peek().copied() {
            None => return Err(bad("unterminated start tag")),
            Some((i, '>')) => {
                end = i + 1;
                break;
            }
            Some((_, '/')) => {
                chars.next();
                match chars.peek().copied() {
                    Some((i, '>')) => {
                        self_closing = true;
                        end = i + 1;
                        break;
                    }
                    _ => return Err(bad("stray '/'")),
                }
            }
            Some((start, c)) if is_name_char(c) => {
                let mut stop = start;
                while let Some(&(i, c)) = chars.peek() {
                    if is_name_char(c) {
                        stop = i + c.len_utf8();
                        chars.next();
                    } else {
                        break;
                    }
                }
                let aname = &rest[start..stop];
                while matches!(chars.peek(), Some(&(_, c)) if c.is_whitespace()) {
                    chars.next();
                }
                if !matches!(chars.next(), Some((_, '='))) {
                    return Err(bad("attribute without a value"));
                }
                while matches!(chars.peek(), Some(&(_, c)) if c.is_whitespace()) {
                    chars.next();
                }
                let (qpos, quote) = match chars.next() {
                    Some((i, q @ ('"' | '\''))) => (i, q),
                    _ => return Err(bad("attribute value is not quoted")),
                };
                let vstart = qpos + 1;
                let vend = loop {
                    match chars.next() {
                        Some((i, c)) if c == quote => break i,
                        Some((_, '<')) => return Err(bad("'<' inside an attribute value")),
                        Some(_) => {}
                        None => return Err(bad("unterminated attribute value")),
                    }
                };
                if attrs.iter().any(|a| a.name == aname) {
                    return Err(bad("duplicate attribute"));
                }
                let raw = &rest[vstart..vend];
                if aname == "xmlns" {
                    decls.push((String::new(), unescape(raw)));
                } else if let Some(p) = aname.strip_prefix("xmlns:") {
                    decls.push((p.to_string(), unescape(raw)));
                }
                attrs.push(Attr {
                    name: aname.to_string(),
                    raw: raw.to_string(),
                    quote,
                    ns: NS_NONE,
                });
            }
            Some(_) => return Err(bad("unexpected character")),
        }
    }
    Ok((
        Element {
            name: name.to_string(),
            ns: NS_NONE,
            attrs,
            raw_open: Some(rest[..end].into()),
            raw_close: None,
            self_closing,
        },
        end,
        decls,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u8 = 1;
    fn classify(uri: &str) -> u8 {
        if uri == "urn:w" {
            W
        } else {
            NS_OTHER
        }
    }

    const SRC: &str = "<?xml version='1.0' encoding=\"UTF-8\"?>\n<w:doc xmlns:w=\"urn:w\"  xmlns:x='urn:x' ><!-- c --><w:p  w:id = '1'><w:r><w:t xml:space=\"preserve\">a &amp; b&#x20;</w:t ></w:r><x:odd a=\"1\"/><w:e></w:e></w:p></w:doc>\n";

    #[test]
    fn an_unmodified_tree_serializes_byte_for_byte() {
        let d = XmlDoc::parse(SRC, classify).unwrap();
        assert_eq!(d.serialize(), SRC);
    }

    #[test]
    fn names_resolve_through_any_prefix() {
        let src =
            "<a:doc xmlns:a=\"urn:w\"><a:p a:id=\"7\"><b xmlns=\"urn:w\" id=\"3\"/></a:p></a:doc>";
        let d = XmlDoc::parse(src, classify).unwrap();
        let p = d.child(d.root(), W, "p").unwrap();
        assert_eq!(d.attr(p, W, "id").as_deref(), Some("7"));
        let b = d.child(p, W, "b").unwrap();
        assert_eq!(d.attr(b, NS_NONE, "id").as_deref(), Some("3"));
        assert_eq!(d.prefix_for(p, W).as_deref(), Some("a"));
    }

    #[test]
    fn edits_respell_only_the_touched_tags() {
        let mut d = XmlDoc::parse(SRC, classify).unwrap();
        let p = d.child(d.root(), W, "p").unwrap();
        let r = d.child(p, W, "r").unwrap();
        let t = d.child(r, W, "t").unwrap();
        assert_eq!(d.own_text(t), "a & b ");
        d.set_text(t, "x < y");
        let r2 = d.deep_clone(r);
        d.insert_after(r, r2);
        let b = d.new_element(p, W, "b", "w");
        d.set_attr(b, W, "val", "w", "1\"");
        d.append(p, b);
        d.set_attr(p, W, "id", "w", "2");
        let out = d.serialize();
        assert!(out.contains("<w:p w:id=\"2\">"), "{out}");
        assert!(out.contains("<w:t xml:space=\"preserve\">x &lt; y</w:t >"));
        assert!(out.contains("<x:odd a=\"1\"/><w:e></w:e><w:b w:val=\"1&quot;\"/></w:p>"));
        assert!(out.starts_with("<?xml version='1.0' encoding=\"UTF-8\"?>\n<w:doc xmlns:w=\"urn:w\"  xmlns:x='urn:x' ><!-- c -->"));
        assert_eq!(out.matches("x &lt; y").count(), 2);
        XmlDoc::parse(&out, classify).unwrap();
    }

    #[test]
    fn wrap_unwrap_detach_and_self_closing_shape() {
        let mut d =
            XmlDoc::parse("<w:a xmlns:w=\"urn:w\"><w:b/><w:c/><w:d/></w:a>", classify).unwrap();
        let a = d.root();
        let kids: Vec<NodeId> = d.elements(a).collect();
        let ins = d.new_element(a, W, "ins", "w");
        d.wrap(kids[0], kids[1], ins);
        assert_eq!(
            d.serialize(),
            "<w:a xmlns:w=\"urn:w\"><w:ins><w:b/><w:c/></w:ins><w:d/></w:a>"
        );
        let t = d.new_text("hi");
        d.append(kids[2], t);
        assert!(d.serialize().ends_with("<w:d>hi</w:d></w:a>"));
        d.unwrap(ins);
        d.detach(kids[1]);
        assert_eq!(
            d.serialize(),
            "<w:a xmlns:w=\"urn:w\"><w:b/><w:d>hi</w:d></w:a>"
        );
        d.rename_local(kids[0], "z");
        assert!(d.serialize().contains("<w:z/>"));
    }

    #[test]
    fn malformed_input_is_refused() {
        for bad in [
            "<a><b></a>",
            "<a>",
            "<a/><b/>",
            "<!DOCTYPE a><a/>",
            "<a b=1/>",
            "<a b='1' b='2'/>",
            "text<a/>",
            "",
        ] {
            assert!(XmlDoc::parse(bad, classify).is_err(), "{bad}");
        }
    }

    #[test]
    fn unescape_handles_entities_and_leaves_unknown_ones() {
        assert_eq!(unescape("&lt;&#65;&#x42;&amp;&nbsp;&"), "<AB&&nbsp;&");
    }
}
