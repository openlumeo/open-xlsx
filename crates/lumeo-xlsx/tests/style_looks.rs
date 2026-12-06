//! The `styles:` read never shows two cells as one look unless their stored
//! formatting is identical, and it says what the printed attributes leave
//! out. The case behind it: an agent rebuilt a cell's look on other cells
//! with `set_style` from the attributes it had read, read the styles again,
//! saw one rectangle and stopped, while the fonts in the file were different
//! (the source's named no size and no font; `copy_format` would have been
//! exact). The workbooks are generated here.

mod common;
use common::*;
use lumeo_core::FormatEngine;
use serde_json::{json, Value};

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

/// A styles part the way a library that writes only what it was told
/// writes it: font 1 is nothing but a colour, fill 2 has no bgColor, and
/// protection states both flags.
fn sparse_styles() -> String {
    format!(
        r#"<styleSheet xmlns="{NS}"><numFmts count="1"><numFmt numFmtId="164" formatCode="$#,##0" /></numFmts><fonts count="2"><font><name val="Calibri" /><family val="2" /><color theme="1" /><sz val="11" /><scheme val="minor" /></font><font><color rgb="000000FF" /></font></fonts><fills count="3"><fill><patternFill /></fill><fill><patternFill patternType="gray125" /></fill><fill><patternFill patternType="solid"><fgColor rgb="00FFF2CC" /></patternFill></fill></fills><borders count="1"><border><left /><right /><top /><bottom /><diagonal /></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" /></cellStyleXfs><cellXfs count="3"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" /><xf numFmtId="164" fontId="1" fillId="2" borderId="0" applyProtection="1" xfId="0"><protection locked="0" hidden="0" /></xf><xf numFmtId="0" fontId="0" fillId="0" borderId="0" applyProtection="1" xfId="0"><protection locked="0" hidden="0" /></xf></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0" /></cellStyles></styleSheet>"#
    )
}

/// Inputs!B2 carries the look; B3:B4 are plain unlocked inputs.
fn inputs_book() -> Vec<u8> {
    let mut b = Book::new();
    b.styles = Some(sparse_styles());
    let rows: String = [(2, 1, 1000), (3, 2, 500), (4, 2, 250)]
        .iter()
        .map(|(r, s, v)| {
            format!(
                r#"<row r="{r}">{}<c r="B{r}" s="{s}"><v>{v}</v></c></row>"#,
                istr(&format!("A{r}"), "x")
            )
        })
        .collect();
    b.sheet("Inputs", &format!("<sheetData>{rows}</sheetData>"))
        .build()
}

fn styles_of(v: &Value) -> &Vec<Value> {
    v["styles"].as_array().unwrap()
}

const SOURCE_ALSO: &str = "font: no name, size; fill: no bgColor";

#[test]
fn a_rebuilt_look_is_not_shown_as_the_copied_one() {
    let e = engine_bytes(inputs_book());
    let before = e.read("styles:Inputs!B2:B4", 0, 0).unwrap();
    assert_eq!(
        before["styles"],
        json!([
            {"range": "B2", "fill": "00FFF2CC", "font_color": "000000FF", "number_format": "$#,##0",
             "locked": false, "hidden": false, "also": SOURCE_ALSO},
            {"range": "B3:B4", "locked": false, "hidden": false},
        ]),
        "{before}"
    );

    // rebuild B2's look on B3:B4 from exactly the attributes the read printed
    let mut op = before["styles"][0].clone();
    let o = op.as_object_mut().unwrap();
    o.remove("range");
    o.remove("also");
    o.insert("op".into(), json!("set_style"));
    o.insert("target".into(), json!("Inputs!B3:B4"));
    let mut rebuilt = session_bytes(inputs_book());
    commit(&mut rebuilt, json!([op]));
    // set_style kept the cells' own font (Calibri 11) and changed its colour
    let st = part(&rebuilt, "xl/styles.xml");
    assert!(
        st.contains(r#"<font><sz val="11" /><color rgb="000000FF"/><name val="Calibri" /><family val="2" /><scheme val="minor" /></font>"#),
        "{st}"
    );
    let v = rebuilt.engine().read("styles:Inputs!B2:B4", 0, 0).unwrap();
    let list = styles_of(&v);
    assert_eq!(list.len(), 2, "two rectangles, not one: {v}");
    assert_eq!(list[0]["range"], "B2");
    assert_eq!(list[1]["range"], "B3:B4");
    // the difference is stated, on the cell whose format the attributes do not fully describe
    assert_eq!(list[0]["also"], SOURCE_ALSO);
    assert!(list[1].get("also").is_none(), "{v}");
    // and it is the only difference in what is printed: the old read, which
    // compared these attributes alone, showed one rectangle B2:B4
    let attrs = |x: &Value| {
        let mut o = x.as_object().unwrap().clone();
        o.remove("range");
        o.remove("also");
        o
    };
    assert_eq!(attrs(&list[0]), attrs(&list[1]));
    // read one at a time, the two still do not look the same
    let one = |t: &str| {
        let mut x = rebuilt.engine().read(t, 0, 0).unwrap()["styles"][0].clone();
        x.as_object_mut().unwrap().remove("range");
        x
    };
    assert_ne!(one("styles:Inputs!B2"), one("styles:Inputs!B3"));
    assert_eq!(one("styles:Inputs!B3"), one("styles:Inputs!B4"));
    // every form of the read
    for t in ["styles:Inputs", "styles"] {
        assert_eq!(
            rebuilt.engine().read(t, 0, 0).unwrap()["styles"],
            v["styles"]
        );
    }

    // copy_format gives the cells the source's stored format: one rectangle
    let mut copied = session_bytes(inputs_book());
    commit(
        &mut copied,
        json!([{"op": "copy_format", "from": "Inputs!B2", "to": "Inputs!B3:B4"}]),
    );
    let v = copied.engine().read("styles:Inputs!B2:B4", 0, 0).unwrap();
    let mut want = before["styles"][0].clone();
    want["range"] = json!("B2:B4");
    assert_eq!(v["styles"], json!([want]), "{v}");
    // ... also when only some categories are copied onto the rebuilt cells
    // (the destination's xf is a different record with the same content)
    commit(
        &mut rebuilt,
        json!([{"op": "copy_format", "from": "Inputs!B2", "to": "Inputs!B3:B4", "what": ["font", "fill"]}]),
    );
    let again = rebuilt.engine().read("styles:Inputs!B2:B4", 0, 0).unwrap();
    assert_eq!(again["styles"], v["styles"], "{again}");
}

#[test]
fn the_read_points_to_copy_format() {
    let e = engine_bytes(inputs_book());
    let rule = "to copy a cell's exact formatting use copy_format {from,to}, not set_style";
    for t in ["styles:Inputs!B2:B4", "styles:Inputs", "styles"] {
        assert_eq!(e.read(t, 0, 0).unwrap()["note"], rule, "{t}");
    }
    assert!(rule.len() <= 90);
    // nothing to copy, nothing to say
    let v = e.read("styles:Inputs!A2:A4", 0, 0).unwrap();
    assert_eq!(v["count"], 0);
    assert!(v.get("note").is_none(), "{v}");
    // the same rule where set_style is described
    let schema = e.op_schema();
    let set_style = schema["ops"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["op"] == "set_style")
        .unwrap();
    assert!(set_style["note"].as_str().unwrap().ends_with(rule));
}

/// Formats as Excel writes them (complete fonts, fills with a bgColor,
/// border sides with a colour) next to ones that differ from them only in
/// what is stored.
fn mixed_styles() -> String {
    let font = |extra: &str, color: &str, name: &str, scheme: &str| {
        format!(
            r#"<font>{extra}<sz val="11"/>{color}<name val="{name}"/><family val="2"/>{scheme}</font>"#
        )
    };
    let fonts = [
        font("", r#"<color theme="1"/>"#, "Calibri", r#"<scheme val="minor"/>"#),
        font("<b/>", r#"<color theme="1"/>"#, "Calibri", r#"<scheme val="minor"/>"#),
        // the same bold font, spelled another way
        r#"<font><scheme val="minor"/><family val="2"/><name val="Calibri"/><color theme="1"/><sz val="11.0"/><i val="0"/><b val="true"/></font>"#.to_string(),
        "<font><b/></font>".to_string(),
        font("", r#"<color theme="0"/>"#, "Arial", ""),
    ];
    let solid = |fg: &str, bg: &str| {
        format!(r#"<fill><patternFill patternType="solid">{fg}{bg}</patternFill></fill>"#)
    };
    let bg = r#"<bgColor indexed="64"/>"#;
    let fills = [
        r#"<fill><patternFill patternType="none"/></fill>"#.to_string(),
        r#"<fill><patternFill patternType="gray125"/></fill>"#.to_string(),
        solid(r#"<fgColor rgb="FFFFF2CC"/>"#, bg),
        solid(r#"<fgColor rgb="FFFFF2CC"/>"#, ""),
        solid(r#"<fgColor theme="4" tint="0.79998168889431442"/>"#, bg),
        solid(r#"<fgColor theme="4" tint="0.79991"/>"#, bg),
    ];
    let side = |n: &str, inner: &str| format!(r#"<{n} style="thin">{inner}</{n}>"#);
    let boxed = |inner: &str| {
        format!(
            "<border>{}{}{}{}<diagonal/></border>",
            side("left", inner),
            side("right", inner),
            side("top", inner),
            side("bottom", inner)
        )
    };
    let borders = [
        "<border><left/><right/><top/><bottom/><diagonal/></border>".to_string(),
        boxed(""),
        boxed(r#"<color indexed="64"/>"#),
        r#"<border><left/><right/><top/><bottom style="thin"/><diagonal/></border>"#.to_string(),
    ];
    let xf = |num: u32, font: u32, fill: u32, border: u32, rest: &str, kids: &str| {
        format!(
            r#"<xf numFmtId="{num}" fontId="{font}" fillId="{fill}" borderId="{border}"{rest}>{kids}</xf>"#
        )
    };
    let xfs = [
        xf(0, 0, 0, 0, r#" xfId="0""#, ""),
        // 1, 2: bold on a filled cell, as Excel writes it; twice, spelled differently
        xf(0, 1, 2, 0, r#" xfId="0" applyFont="1" applyFill="1""#, ""),
        xf(0, 2, 2, 0, "", ""),
        // 3: the same look from a font and a fill that say less
        xf(0, 3, 3, 0, r#" xfId="0""#, ""),
        // 4: another font, white text
        xf(0, 4, 0, 0, r#" xfId="0""#, ""),
        // 5, 6: a box, plain and with the colour Excel writes; 7: a bottom line
        xf(0, 0, 0, 1, r#" xfId="0""#, ""),
        xf(0, 0, 0, 2, r#" xfId="0""#, ""),
        xf(0, 0, 0, 3, r#" xfId="0""#, ""),
        // 8, 9: one theme colour, two tints that print the same
        xf(0, 0, 4, 0, r#" xfId="0""#, ""),
        xf(0, 0, 5, 0, r#" xfId="0""#, ""),
        // 10: the Percent cell style; 11: the same number format without it
        xf(9, 0, 0, 0, r#" xfId="1""#, ""),
        xf(9, 0, 0, 0, r#" xfId="0""#, ""),
        // 12: alignment beyond what set_style takes, wrap stated as off
        xf(
            0,
            0,
            0,
            0,
            r#" xfId="0""#,
            r#"<alignment horizontal="left" indent="1" wrapText="0"/>"#,
        ),
        // 13: a number format id with no code in the file
        xf(50, 0, 0, 0, r#" xfId="0""#, ""),
        // 14: text kept as typed; 15: a pattern, not a colour
        xf(0, 0, 0, 0, r#" xfId="0" quotePrefix="1""#, ""),
        xf(0, 0, 1, 0, r#" xfId="0""#, ""),
        // 16: locked said in so many words
        xf(0, 0, 0, 0, r#" xfId="0""#, r#"<protection locked="1"/>"#),
    ];
    format!(
        r#"<styleSheet xmlns="{NS}"><fonts count="{}">{}</fonts><fills count="{}">{}</fills><borders count="{}">{}</borders><cellStyleXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/><xf numFmtId="9" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="{}">{}</cellXfs><cellStyles count="2"><cellStyle name="Normal" xfId="0" builtinId="0"/><cellStyle name="Percent" xfId="1" builtinId="5"/></cellStyles></styleSheet>"#,
        fonts.len(),
        fonts.concat(),
        fills.len(),
        fills.concat(),
        borders.len(),
        borders.concat(),
        xfs.len(),
        xfs.concat()
    )
}

/// Row r holds one cell per column of `styles` (0 = no cell).
fn mixed_book(rows: &[&[u32]]) -> Vec<u8> {
    let mut b = Book::new();
    b.styles = Some(mixed_styles());
    let mut data = String::new();
    for (r, styles) in rows.iter().enumerate() {
        let cells: String = styles
            .iter()
            .enumerate()
            .filter(|(_, s)| **s > 0)
            .map(|(c, s)| {
                let col = (b'A' + c as u8) as char;
                format!(r#"<c r="{col}{}" s="{s}"><v>1</v></c>"#, r + 1)
            })
            .collect();
        data.push_str(&format!(r#"<row r="{}">{cells}</row>"#, r + 1));
    }
    b.sheet("S", &format!("<sheetData>{data}</sheetData>"))
        .build()
}

fn looks(rows: &[&[u32]]) -> Value {
    engine_bytes(mixed_book(rows))
        .read("styles:S", 0, 0)
        .unwrap()["styles"]
        .clone()
}

#[test]
fn spelling_does_not_split_a_look_and_stored_differences_do() {
    // two xfs and two fonts that are the same format written differently
    // are one rectangle, with nothing to add: set_style rebuilds it
    assert_eq!(
        looks(&[&[1, 2]]),
        json!([{"range": "A1:B1", "bold": true, "fill": "FFFFF2CC"}])
    );
    // the same attributes from a font with only <b/> and a fill with no
    // bgColor: its own rectangle, and it says what it lacks
    assert_eq!(
        looks(&[&[1, 3]]),
        json!([
            {"range": "A1", "bold": true, "fill": "FFFFF2CC"},
            {"range": "B1", "bold": true, "fill": "FFFFF2CC",
             "also": "font: no name, size, color; fill: no bgColor"},
        ])
    );
    // down a column too
    assert_eq!(looks(&[&[1], &[3], &[3]]).as_array().unwrap().len(), 2);
}

#[test]
fn what_the_attributes_leave_out_is_said_in_also() {
    let one = |s: u32| {
        let mut v = looks(&[&[s]])[0].clone();
        v.as_object_mut().unwrap().remove("range");
        v
    };
    // a colour that is not an rgb, and a font that is not the theme's
    assert_eq!(
        one(4),
        json!({"font_name": "Arial", "also": "font: color.theme=0, no scheme"})
    );
    // `border` is one style on all four sides; anything else is spelled out
    assert_eq!(one(5), json!({"border": "thin"}));
    assert_eq!(
        one(6),
        json!({"border": "thin", "also": "border: all.color.indexed=64"})
    );
    assert_eq!(one(7), json!({"also": "border: bottom.style=thin"}));
    assert_eq!(
        one(8),
        json!({"fill": "theme:4", "also": "fill: fgColor.tint=0.8"})
    );
    // a named cell style is part of the format
    assert_eq!(
        looks(&[&[10, 11]]),
        json!([
            {"range": "A1", "number_format": "0%", "also": "cell style: Percent"},
            {"range": "B1", "number_format": "0%"},
        ])
    );
    assert_eq!(
        one(12),
        json!({"horizontal": "left", "wrap": false, "also": "alignment: indent=1"})
    );
    assert_eq!(one(13), json!({"also": "number_format: numFmtId=50"}));
    assert_eq!(one(14), json!({"also": "xf: quotePrefix"}));
    assert_eq!(one(15), json!({"also": "fill: patternType=gray125"}));
    assert_eq!(one(16), json!({"locked": true}));
}

#[test]
fn looks_that_would_still_print_alike_get_a_mark() {
    // two tints of one theme colour that are the same to three places
    let v = looks(&[&[8, 9, 8]]);
    let list = v.as_array().unwrap();
    assert_eq!(list.len(), 3, "{v}");
    let also: Vec<&str> = list.iter().map(|x| x["also"].as_str().unwrap()).collect();
    assert!(
        also[0].starts_with("fill: fgColor.tint=0.8; stored differently (#"),
        "{v}"
    );
    assert_ne!(also[0], also[1]);
    assert_eq!(also[0], also[2], "the mark belongs to the format");
}
