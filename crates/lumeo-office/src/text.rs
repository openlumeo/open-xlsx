//! Tag-stripping for search: the visible text of an XML part.

use quick_xml::events::Event;
use quick_xml::Reader;

/// Which text to keep when stripping a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextScope {
    /// Everything except formula text (`<f>` elements in spreadsheets).
    Values,
    /// Only formula text.
    Formulas,
    /// All text.
    Both,
}

impl TextScope {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "values" => Some(Self::Values),
            "formulas" => Some(Self::Formulas),
            "both" => Some(Self::Both),
            _ => None,
        }
    }
}

/// Elements whose end separates text blocks (paragraphs, rows, cells, ...).
fn is_block(local: &str) -> bool {
    matches!(
        local,
        "p" | "tr" | "tc" | "row" | "c" | "si" | "br" | "tab" | "f" | "v" | "cr"
    )
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// Text content of `xml` with tags removed. Block-level element ends become
/// newlines so words from different paragraphs/cells do not run together.
/// Malformed XML stops extraction at the error (what was read is returned).
pub fn strip_tags(xml: &str, scope: TextScope) -> String {
    let mut reader = Reader::from_str(xml);
    let mut out = String::new();
    let mut in_formula = 0usize;
    let keep = |in_f: usize| match scope {
        TextScope::Both => true,
        TextScope::Values => in_f == 0,
        TextScope::Formulas => in_f > 0,
    };
    let newline = |out: &mut String| {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    };
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if local(e.name().as_ref()) == "f" {
                    in_formula += 1;
                }
            }
            Ok(Event::Empty(e)) => {
                let n = e.name();
                let l = local(n.as_ref());
                if matches!(l, "br" | "tab" | "cr") && keep(in_formula) {
                    newline(&mut out);
                }
            }
            Ok(Event::End(e)) => {
                let n = e.name();
                let l = local(n.as_ref());
                if l == "f" {
                    in_formula = in_formula.saturating_sub(1);
                    if scope != TextScope::Values {
                        newline(&mut out);
                    }
                } else if is_block(l) && keep(in_formula) {
                    newline(&mut out);
                }
            }
            Ok(Event::Text(t)) => {
                if keep(in_formula) {
                    out.push_str(&t.xml10_content());
                }
            }
            Ok(Event::CData(t)) => {
                if keep(in_formula) {
                    out.push_str(&t.xml10_content());
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if keep(in_formula) {
                    if let Ok(Some(c)) = r.resolve_char_ref() {
                        out.push(c);
                    } else {
                        let name = r.xml10_content();
                        out.push_str(match name.as_ref() {
                            "lt" => "<",
                            "gt" => ">",
                            "amp" => "&",
                            "apos" => "'",
                            "quot" => "\"",
                            _ => "",
                        });
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_and_separates_blocks() {
        let xml = r#"<w:body><w:p><w:r><w:t>Hel</w:t></w:r><w:r><w:t>lo &amp; bye</w:t></w:r></w:p><w:p><w:r><w:t>Next&#33;</w:t></w:r></w:p></w:body>"#;
        assert_eq!(strip_tags(xml, TextScope::Both), "Hello & bye\nNext!\n");
    }

    #[test]
    fn formula_scopes() {
        let xml = r#"<row><c r="A1"><f>SUM(B1:B2)</f><v>3</v></c></row>"#;
        assert_eq!(strip_tags(xml, TextScope::Formulas).trim(), "SUM(B1:B2)");
        assert_eq!(strip_tags(xml, TextScope::Values).trim(), "3");
        let both = strip_tags(xml, TextScope::Both);
        assert!(both.contains("SUM(B1:B2)") && both.contains('3'));
    }
}
