# lumeo-xlsx

Lumeo Office for Excel: a command line, an MCP server and a Python package that let AI agents edit
existing Excel workbooks (.xlsx, .xlsm) without breaking them.

An agent sends JSON ops. `lumeo-xlsx` applies all of them or none, checks the result and saves it, and it
reports every change it made, including the ones that followed from the request. Parts of the file
that an edit does not need are written back byte for byte. When an op cannot be done safely, it is
refused with a reason written for a model and, when the fix is knowable, ready-to-run corrected ops.
It runs locally: no network calls, no telemetry.

What it covers: rows and columns inserted or deleted with every reference, name, validation, conditional format and chart range kept right, formulas and values set, sheets added, renamed or deleted, styles, number formats, column widths, frozen panes, data validation, charts and pictures. After each edit it recalculates the workbook with IronCalc, so a reader that never recalculates still sees correct values, and it checks the result before saving.

## Why

Agents asked to change an Office file tend to unzip it and edit the XML, or to regenerate it with a
library that drops what it does not model. Both break real files: references go stale, formatting
and comments disappear, the application refuses to open the result or "repairs" it. lumeo-xlsx is built
for the other case: a person's existing file, where everything except the requested change must
stay as it was, and where the agent needs to know what its edit touched.

## Install from source

Needs a recent stable Rust (tested with 1.99 and 1.100).

```sh
git clone https://github.com/openlumeo/lumeo-xlsx && cd lumeo-xlsx
cargo install --path crates/lumeo-xlsx-cli   # the lumeo-xlsx command
cargo install --path crates/lumeo-mcp        # the lumeo-xlsx-mcp server
pip install ./crates/lumeo-py                # the Python package lumeo_xlsx (built with maturin)
```

Release binaries and wheels (`pip install lumeo-xlsx`) come with tagged releases.

An earlier build was briefly published on PyPI as `open-xlsx` 0.1.0; it is yanked. Install `lumeo-xlsx`.

## Quick start

```sh
cd "$(mktemp -d)"
lumeo-xlsx new budget.xlsx --sheet Plan '[{"op":"set_range","target":"Plan!A1:B3","values":[["Item","Cost"],["Rent",1200],["Power",150]]},{"op":"set_range","target":"Plan!A4","values":[["Total"]]},{"op":"set_formula","target":"Plan!B4","formula":"=SUM(B2:B3)"}]'
lumeo-xlsx outline budget.xlsx                  # sheets, headers, a sample of rows
lumeo-xlsx read budget.xlsx "Plan!A1:B4"        # values, formulas and computed results
lumeo-xlsx apply budget.xlsx '[{"op":"insert_rows","sheet":"Plan","before":4,"grow_adjacent":true},{"op":"set_range","target":"Plan!A4:B4","values":[["Water",60]]}]' --out budget-v2.xlsx
#   changed: shifted A4:B4 -> A5:B5, repaired SUM(B2:B3) -> SUM(B2:B4), recalculated 1350 -> 1410
lumeo-xlsx apply budget.xlsx '[{"op":"rename_sheet","sheet":"Nope","to":"Costs"}]' --out x.xlsx
#   exit 2, nothing written: target_not_found, with the corrected op as a ready-to-run option
lumeo-xlsx schema                               # every op on one line; `schema OP` for one op in detail
```

Output is one line of JSON; `--full` prints the complete report. Exit codes: 0 done, 2 refused
(nothing written), 1 usage or I/O error. The agent guide, [`docs/SKILL.md`](docs/SKILL.md), is the
whole manual for a model; give it to your agent as a skill.

## MCP server and Python

`claude mcp add lumeo-xlsx -- lumeo-xlsx-mcp` (or any MCP client, stdio). Tools: open, create, outline, read, find, explain, plan, commit, verify, undo, save, close, op_schema. The server's
instructions and tool descriptions carry the editing loop and how to act on each refusal.

```python
import lumeo_xlsx

doc = lumeo_xlsx.open("budget.xlsx")
doc.outline(budget=2000)
receipt = doc.commit([{"op": "set", "target": "Plan!B2", "value": 1250}], expect=doc.revision)
assert doc.verify()["passed"]
doc.save("budget-v3.xlsx")
```

Every failure raises `lumeo_xlsx.Refusal` with `kind`, `where_`, `why`, `retryable` and `options`. The MCP,
Python and Rust reference is [`docs/API.md`](docs/API.md).

## Benchmark: Paper's harness

Paper Instruments' published Office eval (Harbor + OpenCode, Paper's tasks and unmodified graders),
with Lumeo added as one more setup: 19 xlsx tasks x 5 models x 1 trial per setup, Paper's method.

| | Paper (paper-xlsx) | Lumeo (lumeo-xlsx) |
|---|---|---|
| Passed (5 models x 19 tasks x 1 trial) | 85/95 (89.5%) | 89/95 (93.7%) |
| Mean tokens per trial | 216,033 | 79,753 (-63%) |
| Cost of the graded trials | $13.38 | $6.36 (-52%) |
| Trials that opened raw package XML | 54/95 | 0/95 |

Paper's own post reports 83/95 for its setup.

| Model | Paper | Lumeo |
|---|---|---|
| Opus 5 | 18/19 | 18/19 |
| GPT-5.6 Sol | 16/19 | 18/19 |
| Grok 4.6 | 16/19 | 18/19 |
| DeepSeek V4.1 Flash | 18/19 | 18/19 |
| GLM-5.3-Flash | 17/19 | 17/19 |

Each model ran each task once: the accuracy differences are not statistically significant. The
token and cost savings hold on every model.

- The agent guide and the engine fixes were developed on these 19 tasks.
- Four ops (set_defined_name, delete_defined_name, set_validation_range, set_conditional_format_range) and the grow_adjacent option of insert_rows and insert_cols were added after the first GLM pilot run failed revenue-plan-row-insertion, one of these 19 tasks.
- An op example in the guide leaked part of one task's answer (B6 and Base/Upside/Downside, new-workbook-creation-control); it was fixed in commit 42b0584 of the development repository.
- Lumeo's failures: the dropdown task on all five models (the grader expects openpyxl's data validation defaults; Lumeo keeps Excel's) and one formula spelling by GLM.

Method, scripts and records: [`bench/RESULTS.md`](bench/RESULTS.md).

## Head-to-head with Paper's library (no model)

From [`bench/office-h2h/RESULTS.md`](bench/office-h2h/RESULTS.md), on generated and corpus files:

- Paper's 19 xlsx tasks, solved by fixed scripts and graded by Paper's graders (no model): Lumeo's JSON ops 19/19, hand-written paper-xlsx scripts 19/19. Lumeo changed fewer or the same number of package parts in every task.
- A 200,101-formula workbook (open, edit, save): Lumeo is 3.7-8.1x faster, but uses 1.1-1.7x MORE peak memory (445-590 MB against 338-396 MB), because it recalculates the whole workbook with IronCalc. Afterwards all 200,101 cached values are correct; paper-xlsx rewrites 22 of 26 parts and deletes every cached value, so a reader that does not recalculate sees no numbers.
- Formula values after an edit: 33 correct values for readers that never recalculate, against 0.
- Unsafe files: Lumeo refuses every hostile package, at about 8 MB of memory; paper-xlsx accepts both 300 MB zip bombs, a part named with an absolute path and a file with leading bytes.
- Where Paper is better: the whole openpyxl API (Lumeo's ops do not cover whole-row or column styles, new conditional-format rules, chartEx charts, or adding and removing chart series), lower memory on large workbooks, and no calculation engine to trust (Lumeo's values rest on IronCalc for every function a workbook uses).

## Repository layout

- `crates/lumeo-core`: the package layer (safe zip intake, byte-preserving save) and the agent contract
  (ops, receipts, refusals, verify).
- `crates/lumeo-xlsx`: the engine. `crates/lumeo-calc`: recalculation with IronCalc (vendored in `vendor/ironcalc`).
- `crates/lumeo-office`: opens a file as an editing session. `crates/lumeo-xlsx-cli`: the command line
  (binary `lumeo-xlsx`; the crate is `lumeo-xlsx-cli` because `lumeo-xlsx` is the engine).
  `crates/lumeo-mcp`: the MCP server. `crates/lumeo-py`: the Python package.
- `tests/corpus`: hostile packages, Paper's MIT eval fixtures for xlsx, and one docx and one pptx fixture that the shared tests open read-only; `tests/corpus/blocks`: generated workbooks for the block detector and the guide's examples.
- `bench`: the benchmark scripts, specs and records.

Gates: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace`.

## Sibling repositories

The three repositories share one core and are exported from one source, so `lumeo-core` is the same in
each; parts of the shared source that serve the other formats are compiled out here.

- [`lumeo-xlsx`](https://github.com/openlumeo/lumeo-xlsx): Excel (this repository)
- [`lumeo-docx`](https://github.com/openlumeo/lumeo-docx): Word
- [`lumeo-pptx`](https://github.com/openlumeo/lumeo-pptx): PowerPoint

## License and credits

MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`). Third-party material: `THIRD_PARTY_NOTICES.md`.

- [Paper Instruments](https://www.paperinstruments.com)' Office evals (MIT): the task fixtures in
  `tests/corpus/paper-evals/` (`LICENSE-paper-office-evals`), and the tasks and graders the benchmark
  runs. Lumeo Office is not a fork of Paper's libraries and contains none of their code.
- [IronCalc](https://github.com/ironcalc/IronCalc) (MIT OR Apache-2.0) computes formula values. Version 0.9.1 is vendored with one change: its import-time prints go to stderr, so they cannot corrupt the MCP server's stdout (`vendor/README.md`).
