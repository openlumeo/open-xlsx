//! chart_repoint, chart cache upkeep, replace_image, and how charts and
//! images show up in outline/read.

mod common;
use common::*;
use lumeo_core::{Cause, RefusalKind};
use serde_json::{json, Value};
use std::io::{Cursor, Read, Write};

const CHART: &str = "xl/charts/chart1.xml";
const RELS: &str = "xl/drawings/_rels/drawing1.xml.rels";
const DRAWING: &str = "xl/drawings/drawing1.xml";

fn media(s: &lumeo_core::Session, name: &str) -> Vec<u8> {
    s.engine().package().part(name).unwrap().to_vec()
}

fn replacement_png() -> Vec<u8> {
    // a real 2x1 PNG (from the corpus image's header, re-sized)
    let mut b = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
    b.extend_from_slice(&2u32.to_be_bytes());
    b.extend_from_slice(&1u32.to_be_bytes());
    b.extend_from_slice(b"\x08\x06\x00\x00\x00rest-of-file");
    b
}

fn b64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for ch in data.chunks(3) {
        let n = (ch[0] as u32) << 16
            | (*ch.get(1).unwrap_or(&0) as u32) << 8
            | *ch.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= ch.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Rewrite one part of a package (uncompressed text), keeping the others.
fn with_part(bytes: &[u8], name: &str, f: impl Fn(String) -> String) -> Vec<u8> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for i in 0..z.len() {
        let mut e = z.by_index(i).unwrap();
        let n = e.name().unwrap().to_string();
        let mut b = vec![];
        e.read_to_end(&mut b).unwrap();
        if n == name {
            b = f(String::from_utf8(b).unwrap()).into_bytes();
        }
        w.start_file(n.as_str(), opts).unwrap();
        w.write_all(&b).unwrap();
    }
    w.finish().unwrap().into_inner()
}

#[test]
fn chart_repoint_updates_refs_and_rewrites_the_value_cache() {
    let p = corpus("chart-series-update");
    let orig = std::fs::read(&p).unwrap();
    let before = {
        let s = session(&p);
        part(&s, CHART)
    };
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"chart_repoint","chart":"xl/charts/chart1.xml","series":"Revenue","values":"Model!$C$2:$E$2","categories":"Model!$C$1:$E$1"}]),
    );
    let ch = part(&s, CHART);
    assert!(
        ch.contains("<cat><numRef><f>'Model'!$C$1:$E$1</f></numRef></cat>"),
        "{ch}"
    );
    assert!(
        ch.contains("<val><numRef><f>'Model'!$C$2:$E$2</f><numCache><formatCode>General</formatCode><ptCount val=\"3\"/><pt idx=\"0\"><v>110</v></pt><pt idx=\"1\"><v>120</v></pt><pt idx=\"2\"><v>130</v></pt></numCache></numRef></val>"),
        "{ch}"
    );
    // the other series is byte for byte the same
    let costs = |x: &str| x[x.find("<ser><idx val=\"1\" />").unwrap()..].to_string();
    assert_eq!(costs(&ch), costs(&before));
    let out = bytes(&s);
    assert_eq!(changed_entries(&orig, &out), [CHART]);
    let refs = items(&r, "chart_ref");
    assert_eq!(refs.len(), 2);
    assert!(refs.iter().all(|i| i.cause == Cause::Requested));
    assert_eq!(refs[1].before, Some(json!("'Model'!$B$2:$E$2")));
    let cache = items(&r, "chart_cache");
    assert_eq!(cache.len(), 1);
    assert_eq!(cache[0].before, Some(json!([100, 110, 120, 130])));
    assert_eq!(cache[0].after, Some(json!([110, 120, 130])));
    assert!(s.verify().unwrap().passed);
    oracle(
        &out,
        json!({"charts": {"Model": [
            {"series": 0, "val": "'Model'!$C$2:$E$2", "cat": "'Model'!$C$1:$E$1", "val_cache": [110, 120, 130]},
            {"series": 1, "val": "'Model'!$B$3:$E$3", "val_cache": [60, 65, 70, 75]}
        ]}}),
    );
}

#[test]
fn chart_repoint_after_column_insert_matches_the_forecast_task() {
    let p = corpus("forecast-quarter-column-insertion");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    commit(
        &mut s,
        json!([
            {"op":"insert_cols","sheet":"Forecast","before":"D","count":1},
            {"op":"set_range","target":"Forecast!D1:D2","values":[["Q2E"],[119]]},
            {"op":"set_range","target":"Forecast!D4","values":[[27]]},
            {"op":"chart_repoint","chart":{"sheet":"Forecast"},"series":0,"values":"Forecast!$D$4:$F$4","categories":"Forecast!$D$1:$F$1"}
        ]),
    );
    let ch = part(&s, CHART);
    assert!(
        ch.contains("<cat><numRef><f>'Forecast'!$D$1:$F$1</f></numRef></cat><val><numRef><f>'Forecast'!$D$4:$F$4</f></numRef></val>"),
        "no cache existed, so none is added: {ch}"
    );
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        [
            CHART,
            DRAWING,
            "xl/workbook.xml",
            "xl/worksheets/sheet2.xml",
            "xl/worksheets/sheet3.xml"
        ]
    );
}

#[test]
fn inserts_refresh_caches_only_when_the_plotted_cells_change() {
    let p = corpus("chart-series-update");
    // rows: the Costs series moves with its row; its cached values stay right
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Model","before":3,"count":1}]),
    );
    assert!(items(&r, "chart_cache").is_empty(), "values did not change");
    assert!(part(&s, CHART).contains(
        "<f>'Model'!$B$4:$E$4</f><numCache><formatCode>General</formatCode><ptCount val=\"4\" />"
    ));
    // columns inside the range: both series grow by an empty point
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"insert_cols","sheet":"Model","before":"C","count":1}]),
    );
    let ch = part(&s, CHART);
    assert!(
        ch.contains("<f>'Model'!$B$2:$F$2</f><numCache><formatCode>General</formatCode><ptCount val=\"5\"/><pt idx=\"0\"><v>100</v></pt><pt idx=\"2\"><v>110</v></pt><pt idx=\"3\"><v>120</v></pt><pt idx=\"4\"><v>130</v></pt></numCache>"),
        "{ch}"
    );
    let cache = items(&r, "chart_cache");
    assert_eq!(cache.len(), 2, "{cache:?}");
    assert_eq!(cache[0].after, Some(json!([100, null, 110, 120, 130])));
    assert!(cache.iter().all(|i| i.cause == Cause::Recalculated));
    oracle(
        &bytes(&s),
        json!({"charts": {"Model": [
            {"series": 0, "val": "'Model'!$B$2:$F$2", "val_cache": [100, null, 110, 120, 130]},
            {"series": 1, "val": "'Model'!$B$3:$F$3", "val_cache": [60, null, 65, 70, 75]}
        ]}}),
    );
}

#[test]
fn value_edits_refresh_the_caches_of_charts_that_plot_them() {
    let p = corpus("chart-series-update");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(&mut s, json!([{"op":"set","target":"Model!C3","value":66}]));
    let ch = part(&s, CHART);
    assert!(ch.contains("<pt idx=\"1\"><v>66</v></pt>"), "{ch}");
    assert!(
        ch.contains("<pt idx=\"1\"><v>110</v></pt>"),
        "Revenue untouched"
    );
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        [CHART, "xl/worksheets/sheet1.xml"]
    );
    assert_eq!(
        items(&r, "chart_cache")[0].location,
        "chart:xl/charts/chart1.xml/series:1/val"
    );
    // a cell outside every series leaves the chart alone
    let mut s = session(&p);
    commit(&mut s, json!([{"op":"set","target":"Model!G9","value":1}]));
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        ["xl/worksheets/sheet1.xml"]
    );
}

#[test]
fn caches_of_uncalculated_formulas_are_dropped_then_written_back() {
    let p = corpus("chart-series-update");
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"set_formula","target":"Model!C2","formula":"=B2+15"}]),
    );
    let ch = part(&s, CHART);
    assert!(
        ch.contains("<val><numRef><f>'Model'!$B$2:$E$2</f></numRef></val>"),
        "C2 has no value yet, so the Revenue cache is removed: {ch}"
    );
    assert!(r
        .warnings
        .iter()
        .any(|w| w.contains("Model!C2") && w.contains("chart cache was removed")));
    let dropped = items(&r, "chart_cache");
    assert_eq!(dropped.len(), 1);
    assert!(dropped[0].after.is_none());
    // the recalculation step fills C2; the cache comes back with its formatCode
    let r2 = s
        .amend(|e, rc| {
            let any: &mut dyn std::any::Any = e;
            let x = any.downcast_mut::<lumeo_xlsx::XlsxEngine>().unwrap();
            let mut v = std::collections::BTreeMap::new();
            v.insert("Model!C2".to_string(), json!(115));
            x.write_cached_values(&v, rc)
        })
        .unwrap();
    let ch = part(&s, CHART);
    assert!(
        ch.contains("<f>'Model'!$B$2:$E$2</f><numCache><formatCode>General</formatCode><ptCount val=\"4\"/><pt idx=\"0\"><v>100</v></pt><pt idx=\"1\"><v>115</v></pt>"),
        "{ch}"
    );
    let back = items(&r2, "chart_cache");
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].after, Some(json!([100, 115, 120, 130])));
}

#[test]
fn chart_repoint_refusals_carry_fixes() {
    let p = corpus("chart-series-update");
    let mut s = session(&p);
    let orig = bytes(&s);
    let cases: Vec<(Value, RefusalKind, &str)> = vec![
        (
            json!({"op":"chart_repoint","chart":"xl/charts/chart1.xml","series":0,"valus":"Model!$C$2:$E$2"}),
            RefusalKind::InvalidOp,
            "values",
        ),
        (
            json!({"op":"chart_repoint","chart":"xl/charts/chart9.xml","series":0,"values":"Model!$C$2:$E$2"}),
            RefusalKind::TargetNotFound,
            "xl/charts/chart1.xml",
        ),
        (
            json!({"op":"chart_repoint","chart":{"sheet":"Modle"},"series":0,"values":"Model!$C$2:$E$2"}),
            RefusalKind::TargetNotFound,
            "Model",
        ),
        (
            json!({"op":"chart_repoint","chart":"Revenue and costs","series":"Revenu","values":"Model!$C$2:$E$2"}),
            RefusalKind::TargetNotFound,
            "\"series\":0",
        ),
        (
            json!({"op":"chart_repoint","chart":"xl/charts/chart1.xml","series":5,"values":"Model!$C$2:$E$2"}),
            RefusalKind::TargetNotFound,
            "\"series\":1",
        ),
        (
            json!({"op":"chart_repoint","chart":"xl/charts/chart1.xml","series":0,"values":"$C$2:$E$2"}),
            RefusalKind::InvalidOp,
            "Model!$C$2:$E$2",
        ),
        (
            json!({"op":"chart_repoint","chart":"xl/charts/chart1.xml","series":0,"values":"Model!$C$2:$E$3"}),
            RefusalKind::InvalidOp,
            "$C$2:$E$2",
        ),
        (
            json!({"op":"chart_repoint","chart":"xl/charts/chart1.xml","series":0,"values":"Modl!$C$2:$E$2"}),
            RefusalKind::TargetNotFound,
            "Model!$C$2:$E$2",
        ),
        (
            json!({"op":"chart_repoint","chart":"xl/charts/chart1.xml","series":0,"name":"Model!A2:A3"}),
            RefusalKind::InvalidOp,
            "$A$2",
        ),
        (
            json!({"op":"chart_repoint","chart":"xl/charts/chart1.xml","series":0,"values":"Model!C:C"}),
            RefusalKind::InvalidOp,
            "$C$1:$C$3",
        ),
    ];
    for (op, kind, fix) in cases {
        let rf = refuse(&mut s, json!([op]));
        assert_eq!(rf.kind, kind, "{op}: {rf:?}");
        assert!(!rf.why.is_empty());
        let opts = serde_json::to_string(&rf.options).unwrap();
        assert!(
            opts.contains(fix),
            "{op}: options {opts} should contain {fix}"
        );
    }
    let rf = refuse(
        &mut s,
        json!([{"op":"chart_repoint","chart":"xl/charts/chart1.xml","series":0}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert_eq!(bytes(&s), orig, "refusals change nothing");
}

#[test]
fn chart_repoint_can_rename_a_series_and_add_categories() {
    let p = corpus("chart-series-update");
    let orig = std::fs::read(&p).unwrap();
    // drop the Costs series' categories to exercise insertion
    let src = with_part(&orig, CHART, |x| {
        x.replacen("<cat><numRef><f>'Model'!$B$1:$E$1</f></numRef></cat><val><numRef><f>'Model'!$B$3:$E$3</f>", "<val><numRef><f>'Model'!$B$3:$E$3</f>", 1)
    });
    let mut s = session_bytes(src);
    let r = commit(
        &mut s,
        json!([{"op":"chart_repoint","chart":"xl/charts/chart1.xml","series":1,"name":"Model!A2","categories":"Model!B1:E1"}]),
    );
    let ch = part(&s, CHART);
    assert!(
        ch.contains("<tx><strRef><f>'Model'!$A$2</f></strRef></tx>"),
        "{ch}"
    );
    assert!(
        ch.contains("<cat><strRef><f>'Model'!$B$1:$E$1</f><strCache><ptCount val=\"4\"/><pt idx=\"0\"><v>Q1</v></pt><pt idx=\"1\"><v>Q2</v></pt><pt idx=\"2\"><v>Q3</v></pt><pt idx=\"3\"><v>Q4</v></pt></strCache></strRef></cat><val>"),
        "a new categories element gets a fresh string cache: {ch}"
    );
    assert_eq!(items(&r, "chart_ref").len(), 2);
    let v = s.engine().read("charts", 0, 0).unwrap();
    assert_eq!(v["charts"][0]["series"][1]["name"], "Revenue");
}

#[test]
fn replace_image_isolates_a_shared_media_part() {
    let p = corpus("isolated-image-replacement");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let old = media(&s, "xl/media/image1.png");
    let drawing_before = part(&s, DRAWING);
    let png = replacement_png();
    let r = commit(
        &mut s,
        json!([{"op":"replace_image","sheet":"Model","image":"H20","data": b64(&png)}]),
    );
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        [RELS, "xl/media/image2.png"],
        "only the relationship and the new media part"
    );
    assert_eq!(
        part(&s, DRAWING),
        drawing_before,
        "anchor, size and crop untouched"
    );
    assert_eq!(media(&s, "xl/media/image2.png"), png);
    assert_eq!(
        media(&s, "xl/media/image1.png"),
        old,
        "the other picture keeps its image"
    );
    let rels = part(&s, RELS);
    assert!(
        rels.contains(r#"Target="/xl/media/image2.png" Id="rId2""#),
        "{rels}"
    );
    assert!(
        rels.contains(r#"Target="/xl/media/image1.png" Id="rId3""#),
        "{rels}"
    );
    let img = items(&r, "image");
    assert_eq!(img.len(), 1);
    assert_eq!(img[0].cause, Cause::Requested);
    assert_eq!(
        img[0].before.as_ref().unwrap()["media"],
        "xl/media/image1.png"
    );
    assert_eq!(
        img[0].after.as_ref().unwrap()["media"],
        "xl/media/image2.png"
    );
    assert!(r
        .warnings
        .iter()
        .any(|w| w.contains("Shared media control")));
    assert!(s.verify().unwrap().passed);
    // now image1 has one user left: a second replacement is done in place
    let r2 = commit(
        &mut s,
        json!([{"op":"replace_image","sheet":"Model","image":"Shared media control","data": b64(&png)}]),
    );
    assert_eq!(items(&r2, "relationship").len(), 0);
    assert_eq!(r2.parts.len(), 1, "{:?}", r2.parts);
    assert_eq!(media(&s, "xl/media/image1.png"), png);
}

#[test]
fn replace_image_with_a_new_format_gets_its_own_part_and_content_type() {
    let p = corpus("isolated-image-replacement");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let jpeg = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00rest".to_vec();
    commit(
        &mut s,
        json!([
            {"op":"replace_image","sheet":"Model","image":0,"data": b64(&replacement_png())},
            {"op":"replace_image","sheet":"Model","image":1,"data": b64(&jpeg)}
        ]),
    );
    let ct = part(&s, "[Content_Types].xml");
    assert!(
        ct.contains(r#"<Default Extension="jpeg" ContentType="image/jpeg"/>"#),
        "{ct}"
    );
    assert_eq!(media(&s, "xl/media/image3.jpeg"), jpeg);
    assert!(
        !s.engine().package().has_part("xl/media/image1.png"),
        "no user left"
    );
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        [
            "[Content_Types].xml",
            RELS,
            "xl/media/image1.png",
            "xl/media/image2.png",
            "xl/media/image3.jpeg"
        ]
    );
    assert!(s.verify().unwrap().passed);
}

#[test]
fn replace_image_gives_its_own_relationship_when_the_id_is_shared() {
    let p = corpus("isolated-image-replacement");
    let orig = std::fs::read(&p).unwrap();
    let src = with_part(&orig, DRAWING, |x| {
        x.replace("r:embed=\"rId3\"", "r:embed=\"rId2\"")
    });
    let mut s = session_bytes(src.clone());
    commit(
        &mut s,
        json!([{"op":"replace_image","sheet":"Model","image":"Image 2","data": b64(&replacement_png())}]),
    );
    let rels = part(&s, RELS);
    assert!(rels.contains(r#"<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="/xl/media/image2.png"/>"#), "{rels}");
    let d = part(&s, DRAWING);
    assert!(
        d.contains(r#"<a:blip cstate="print" r:embed="rId4" />"#),
        "{d}"
    );
    assert_eq!(
        d.matches("r:embed=\"rId2\"").count(),
        1,
        "the other picture keeps rId2"
    );
    assert_eq!(
        changed_entries(&src, &bytes(&s)),
        [RELS, DRAWING, "xl/media/image2.png"]
    );
}

#[test]
fn replace_image_refusals() {
    let p = corpus("isolated-image-replacement");
    let mut s = session(&p);
    let orig = bytes(&s);
    let rf = refuse(
        &mut s,
        json!([{"op":"replace_image","sheet":"Model","image":"H20","data": b64(b"<svg xmlns='x'/>")}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert!(rf.why.contains("not a PNG, JPEG or GIF"), "{}", rf.why);
    let rf = refuse(
        &mut s,
        json!([{"op":"replace_image","sheet":"Model","image":"H21","data": b64(&replacement_png())}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert!(
        serde_json::to_string(&rf.options)
            .unwrap()
            .contains("\"image\":\"Image 2\""),
        "{:?}",
        rf.options
    );
    let rf = refuse(
        &mut s,
        json!([{"op":"replace_image","sheet":"Model","image":"H20","file":"x.png"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert!(
        rf.options.iter().any(|o| o.label == "Drop 'file'"),
        "{:?}",
        rf.options
    );
    let rf = refuse(
        &mut s,
        json!([{"op":"replace_image","sheet":"Model","image":"H20"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    let rf = refuse(
        &mut s,
        json!([{"op":"replace_image","sheet":"Model","image":"H20","path":"/definitely/not/here.png"}]),
    );
    assert_eq!(rf.kind, RefusalKind::IoError);
    let rf = refuse(
        &mut s,
        json!([{"op":"replace_image","sheet":"Model","image":"H20","path":"a.png","data":"aGk="}]),
    );
    assert_eq!(rf.options.len(), 2);
    assert_eq!(bytes(&s), orig);
    // a sheet without pictures
    let mut s = session(&corpus("validation-guided-input"));
    let rf = refuse(
        &mut s,
        json!([{"op":"replace_image","sheet":"Request","image":0,"data": b64(&replacement_png())}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
}

#[test]
fn outline_and_read_show_images_and_charts() {
    let s = session(&corpus("isolated-image-replacement"));
    let o = s.engine().outline(4000).unwrap();
    let imgs = o["images"].as_array().unwrap();
    assert_eq!(imgs.len(), 2);
    assert_eq!(imgs[0]["name"], "Image 2");
    assert_eq!(imgs[0]["anchor"], "H20");
    assert_eq!(imgs[0]["media"], "xl/media/image1.png");
    assert_eq!(imgs[0]["shared"], true);
    let v = s.engine().read("images:Model", 0, 0).unwrap();
    assert_eq!(v["images"][1]["name"], "Shared media control");
    assert_eq!(v["images"][1]["anchor"], "H24");
    assert_eq!(v["images"][1]["shared_with"], json!(["Model!Image 2"]));
    assert_eq!(v["images"][1]["size_emu"], json!([228600, 228600]));
    let c = s.engine().read("chart:xl/charts/chart1.xml", 0, 0).unwrap();
    let ser = &c["charts"][0]["series"];
    assert_eq!(ser[0]["name"], "Revenue");
    assert_eq!(ser[1]["values"], "'Model'!$B$3:$E$3");
    assert_eq!(ser[1]["values_cache"], json!([60, 65, 70, 75]));
    // a tiny budget keeps only counts
    let small = s.engine().outline(120).unwrap();
    assert!(serde_json::to_string(&small).unwrap().len() / 4 <= 120);
    assert!(s.engine().read("images:Nope", 0, 0).is_err());
}
