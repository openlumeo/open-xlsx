//! Spawn `lumeo-xlsx-mcp` and speak raw newline-delimited JSON-RPC to it.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
}

impl Client {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lumeo-xlsx-mcp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout: ChildStdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines: rx,
        }
    }

    fn send(&mut self, msg: Value) {
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(20))
                .expect("server answered in time");
            let v: Value = serde_json::from_str(&line).expect("server writes JSON lines");
            if v["id"] == json!(id) {
                return v;
            }
        }
    }

    /// tools/call; returns (is_error, parsed JSON text content).
    fn call(&mut self, id: u64, name: &str, args: Value) -> (bool, Value) {
        let v = self.request(id, "tools/call", json!({"name": name, "arguments": args}));
        let res = &v["result"];
        assert!(res.is_object(), "{name}: {v}");
        let text = res["content"][0]["text"].as_str().expect("text content");
        (
            res["isError"].as_bool().unwrap_or(false),
            serde_json::from_str(text).expect("tool text is JSON"),
        )
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn corpus(name: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/paper-evals")
        .join(name)
        .display()
        .to_string()
}

#[cfg(feature = "xlsx")]
#[test]
fn initialize_list_and_call_tools_over_stdio() {
    let mut c = Client::spawn();
    let init = c.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "lumeo-test", "version": "0"}
        }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], lumeo_core::program());
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("Never edit raw XML"));
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let list = c.request(2, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "close",
            "commit",
            "create",
            "explain",
            "find",
            "op_schema",
            "open",
            "outline",
            "plan",
            "read",
            "save",
            "undo",
            "verify"
        ]
    );
    let commit = tools.iter().find(|t| t["name"] == "commit").unwrap();
    assert!(commit["description"]
        .as_str()
        .unwrap()
        .contains("Example op"));
    // The MCP guide lives in the server itself (docs/SKILL.md is the CLI
    // guide): the loop in the instructions, the rest on the tool it concerns.
    let instructions = init["result"]["instructions"].as_str().unwrap();
    for word in [
        "doc_id",
        "expect",
        "verify",
        "save",
        "branch on kind",
        "options",
    ] {
        assert!(instructions.contains(word), "instructions mention {word}");
    }
    let desc = |name: &str| -> String {
        let t = tools.iter().find(|t| t["name"] == name).unwrap();
        t["description"].as_str().unwrap().to_string()
    };
    for (tool, words) in [
        (
            "commit",
            &[
                "\"op\":\"set\"",
                "side_effect",
                "stale_target",
                "grow_adjacent",
            ][..],
        ),
        ("open", &["trusted_limits"][..]),
        ("create", &["set_number_format", "overwrite"][..]),
        (
            "read",
            &[
                "next_offset",
                "conditional_formats",
                "charts",
                "images",
                "pivots",
                "errors",
                "part:<name>",
                "computed",
            ][..],
        ),
        (
            "save",
            &["file_changed_on_disk", "file_locked_by_office"][..],
        ),
        (
            "op_schema",
            &["chart_repoint", "replace_image", "set_defined_name"][..],
        ),
    ] {
        for w in words {
            assert!(desc(tool).contains(w), "{tool} description mentions {w}");
        }
    }
    assert_eq!(commit["inputSchema"]["type"], "object");
    assert!(commit["inputSchema"]["properties"]["expect"].is_object());

    // open -> outline
    let path = corpus("revenue-plan-row-insertion--revenue-plan.xlsx");
    let (err, opened) = c.call(3, "open", json!({"path": path}));
    assert!(!err, "{opened}");
    let doc = opened["doc_id"].as_str().unwrap().to_string();
    assert_eq!(opened["format"], "xlsx");
    let rev = opened["revision"].as_str().unwrap().to_string();
    assert!(serde_json::to_string(&opened["outline"]).unwrap().len() / 4 <= 1500);

    let (err, o) = c.call(4, "outline", json!({"doc_id": doc, "budget": 400}));
    assert!(!err);
    assert_eq!(o["revision"], rev);
    assert!(serde_json::to_string(&o["outline"]).unwrap().len() / 4 <= 400);

    let (err, f) = c.call(
        5,
        "find",
        json!({"doc_id": doc, "query": "SUM(", "options": {"in": "formulas"}}),
    );
    assert!(!err, "{f}");
    assert_eq!(f["count"], 2);

    let (err, r) = c.call(
        6,
        "read",
        json!({"doc_id": doc, "target": "'Revenue Plan'!B5:D5"}),
    );
    assert!(!err, "{r}");
    assert_eq!(r["rows"][0]["cells"][0]["value"], 1000);

    // Unknown ops are refused as tool errors carrying the refusal JSON.
    let (err, refusal) = c.call(
        7,
        "commit",
        json!({"doc_id": doc, "ops": [{"op": "set_value", "target": "'Revenue Plan'!B5", "value": 1}], "expect": rev}),
    );
    assert!(err);
    assert_eq!(refusal["refusal"]["kind"], "invalid_op");

    let (err, refusal) = c.call(8, "verify", json!({"doc_id": "nope"}));
    assert!(err);
    assert_eq!(refusal["refusal"]["kind"], "target_not_found");
    assert_eq!(refusal["refusal"]["options"][0]["call"]["tool"], "open");

    // A real edit: dependents are recalculated in the same commit.
    let (err, rc) = c.call(
        9,
        "commit",
        json!({"doc_id": doc, "ops": [{"id": "u1", "op": "set", "target": "'Revenue Plan'!B5", "value": 1100}], "expect": rev}),
    );
    assert!(!err, "{rc}");
    let items = rc["receipt"]["items"].as_array().unwrap();
    let d7 = items
        .iter()
        .find(|i| i["location"] == "'Revenue Plan'!D7")
        .unwrap();
    assert_eq!(d7["before"], 20500);
    assert_eq!(d7["after"], 21500);

    let (err, v) = c.call(10, "verify", json!({"doc_id": doc}));
    assert!(!err);
    assert_eq!(v["passed"], true);

    let (err, u) = c.call(11, "undo", json!({"doc_id": doc}));
    assert!(!err, "{u}");
    let (err, u) = c.call(14, "undo", json!({"doc_id": doc}));
    assert!(err);
    assert_eq!(u["refusal"]["kind"], "nothing_to_undo");

    let (err, s) = c.call(15, "op_schema", json!({"doc_id": doc}));
    assert!(!err, "{s}");

    let (err, _) = c.call(12, "close", json!({"doc_id": doc}));
    assert!(!err);
    let (err, _) = c.call(13, "outline", json!({"doc_id": doc}));
    assert!(err, "closed documents are gone");

    let (err, r) = c.call(14, "open", json!({"path": "/no/such/file.docx"}));
    assert!(err);
    assert_eq!(r["refusal"]["kind"], "io_error");
}

#[cfg(feature = "xlsx")]
#[test]
fn create_author_and_save_over_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("new.xlsx");
    let p = out.display().to_string();
    let mut c = Client::spawn();
    c.request(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let (err, created) = c.call(2, "create", json!({"path": p, "sheets": ["Summary"]}));
    assert!(!err, "{created}");
    assert!(out.exists());
    assert_eq!(created["format"], "xlsx");
    assert_eq!(created["outline"]["sheets"][0]["name"], "Summary");
    let doc = created["doc_id"].as_str().unwrap().to_string();
    let rev = created["revision"].as_str().unwrap().to_string();
    let (err, committed) = c.call(
        3,
        "commit",
        json!({"doc_id": doc, "expect": rev, "ops": [
            {"op": "set_range", "target": "Summary!A1:B1", "values": [["Total", 3]]},
            {"op": "set_font", "target": "Summary!A1", "bold": true},
            {"op": "add_sheet", "name": "Notes"}
        ]}),
    );
    assert!(!err, "{committed}");
    let (err, saved) = c.call(4, "save", json!({"doc_id": doc}));
    assert!(!err, "{saved}");
    // a second create on the same path is refused with options
    let (err, refusal) = c.call(5, "create", json!({"path": p}));
    assert!(err);
    assert_eq!(refusal["refusal"]["kind"], "invalid_op");
    assert_eq!(refusal["refusal"]["options"][1]["call"]["overwrite"], true);
    let (err, reopened) = c.call(6, "open", json!({"path": p}));
    assert!(!err, "{reopened}");
    assert_eq!(reopened["outline"]["sheets"][1]["name"], "Notes");
}

#[test]
fn save_copy_over_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("copy.docx");
    let mut c = Client::spawn();
    c.request(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let src = corpus("rich-block-insertion--eval_fixture_03_structured_surfaces.docx");
    let (_, opened) = c.call(2, "open", json!({"path": src}));
    let doc = opened["doc_id"].as_str().unwrap();
    let (err, saved) = c.call(
        3,
        "save",
        json!({"doc_id": doc, "path": out.display().to_string()}),
    );
    assert!(!err, "{saved}");
    assert_eq!(std::fs::read(&out).unwrap(), std::fs::read(&src).unwrap());
}

/// The formats built in (cargo features of this crate).
fn built() -> Vec<&'static str> {
    [
        (cfg!(feature = "xlsx"), "xlsx"),
        (cfg!(feature = "docx"), "docx"),
        (cfg!(feature = "pptx"), "pptx"),
    ]
    .into_iter()
    .filter_map(|(on, f)| on.then_some(f))
    .collect()
}

/// The instructions, tool descriptions and argument schemas speak of the
/// formats built in and of no other; `create` exists when a format of this
/// build can be created.
#[test]
fn tools_describe_only_the_formats_built_in() {
    let mut c = Client::spawn();
    let init = c.request(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], lumeo_core::program());
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let list = c.request(2, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    let creatable = built().iter().any(|f| *f != "pptx");
    assert_eq!(tools.iter().any(|t| t["name"] == "create"), creatable);
    let text = format!("{}\n{}", init["result"]["instructions"], list["result"]);
    for f in built() {
        assert!(text.contains(f), "{f} is described");
    }
    for f in ["xlsx", "docx", "pptx"] {
        if !built().contains(&f) {
            assert!(
                !text.contains(f),
                "{f} is not built in, but described: {text}"
            );
        }
    }
    // a Word-only server creates documents
    if built() == ["docx"] {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("memo.docx");
        let (err, created) = c.call(3, "create", json!({"path": out.display().to_string()}));
        assert!(!err, "{created}");
        assert_eq!(created["format"], "docx");
        assert!(out.exists());
    }
}
