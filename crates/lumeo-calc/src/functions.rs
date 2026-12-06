//! Find the function names a formula calls and check them against the
//! functions IronCalc implements.

use std::collections::BTreeSet;

/// Function names called in `formula` (uppercase, `_xlfn.`/`_xlws.` prefixes
/// removed). Skips string literals, quoted sheet names and structured-reference
/// brackets, so `"SUM(" & 'My(Sheet)'!A1` yields nothing.
pub(crate) fn called_functions(formula: &str) -> Vec<String> {
    let chars: Vec<char> = formula.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    let mut bracket_depth = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if bracket_depth > 0 {
            match c {
                '[' => bracket_depth += 1,
                ']' => bracket_depth -= 1,
                '\'' if i + 1 < chars.len() => i += 1, // escaped char in table column names
                _ => {}
            }
            i += 1;
            continue;
        }
        match c {
            '"' | '\'' => {
                // String literal or quoted sheet name; doubled quote escapes.
                i += 1;
                while i < chars.len() {
                    if chars[i] == c {
                        if i + 1 < chars.len() && chars[i + 1] == c {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
                i += 1;
            }
            '[' => {
                bracket_depth = 1;
                i += 1;
            }
            c if c.is_alphabetic() || c == '_' || c == '\\' => {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '.')
                {
                    i += 1;
                }
                if i < chars.len() && chars[i] == '(' {
                    let name: String = chars[start..i].iter().collect();
                    out.push(normalize(&name));
                }
            }
            c if c.is_ascii_digit() => {
                // Skip numbers (and things like 1E+5) so "E" isn't read as a name.
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '.') {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out
}

fn normalize(name: &str) -> String {
    let mut n = name.to_ascii_uppercase();
    for p in ["_XLFN._XLWS.", "_XLFN.", "_XLWS."] {
        if let Some(rest) = n.strip_prefix(p) {
            n = rest.to_string();
        }
    }
    n
}

/// True when IronCalc knows this function name.
pub(crate) fn ironcalc_supports(name: &str) -> bool {
    match ironcalc_base::language::get_language("en") {
        Ok(lang) => lang.functions.lookup(name).is_some(),
        Err(_) => false,
    }
}

/// Functions in `formula` that IronCalc does not implement. Calls to defined
/// names (named LAMBDAs) and LAMBDA parameters (`_xlpm.`) are not counted.
pub(crate) fn unsupported_in(formula: &str, defined_names: &BTreeSet<String>) -> Vec<String> {
    called_functions(formula)
        .into_iter()
        .filter(|n| !n.starts_with("_XLPM."))
        .filter(|n| !defined_names.contains(n))
        .filter(|n| !ironcalc_supports(n))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_calls() {
        assert_eq!(
            called_functions(r#"SUM(A1:A3)+_xlfn.XLOOKUP(1,B:B,C:C)&"MAX(" & 'a(b)'!A1"#),
            vec!["SUM", "XLOOKUP"]
        );
        assert_eq!(
            called_functions("Table1[Col(1)]+1E+5"),
            Vec::<String>::new()
        );
        assert_eq!(
            called_functions("IF(ISNUMBER(A1),ROUND(A1,2),\"\")"),
            vec!["IF", "ISNUMBER", "ROUND"]
        );
    }

    #[test]
    fn support() {
        assert!(ironcalc_supports("SUM"));
        assert!(ironcalc_supports("sum"));
        assert!(!ironcalc_supports("NOTAREALFUNCTION"));
        let names = BTreeSet::from(["MYLAMBDA".to_string()]);
        assert_eq!(
            unsupported_in("MYLAMBDA(1)+FOOBAR(2)+SUM(3)", &names),
            vec!["FOOBAR"]
        );
    }
}
