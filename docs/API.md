# Lumeo Office for Excel (lumeo-xlsx): MCP, Python and Rust reference

The command line has its own guide, [`SKILL.md`](SKILL.md). This page is the reference for
the other three surfaces. They share the engine, the ops and the refusals with the CLI, and
they return the complete report (what the CLI prints with `--full`), not the compact one.

## Concepts

- revision: opaque token `<fingerprint12>-r<n>`; pass it as `expect` to commit. It belongs to
  the open session: a saved copy, reopened, starts again at `<its fingerprint>-r0`.
- op: `{"id"?: str, "op": str, ...params}`. Unknown fields -> `invalid_op`. Names and fields
  per format: `op_schema` (CLI: `lumeo-xlsx schema`, one line per op).
- receipt (`lumeo.receipt/v1`): `{format, dry_run, fingerprint_before, op_ids[],
  parts[{part,kind,bytes_before,bytes_after}], items[{location,what,before?,after?,cause,op?}],
  warnings[], skipped_duplicate_ops[], refused[]}`
- cause: `requested` | `shifted` | `repaired` | `recalculated` | `side_effect`
- refusal: `{kind, where?, why, retryable, options[{label, ops[]?, call?}]}`
- refusal kinds: not_a_zip file_too_large too_many_parts part_too_large expansion_too_large
  suspicious_compression_ratio encrypted_package unsupported_compression unsafe_part_name
  duplicate_part_name trailing_or_leading_bytes corrupt_part missing_part invalid_xml
  target_not_found ambiguous_target stale_target invalid_op unsupported_structure
  protected_content would_break_references file_changed_on_disk file_locked_by_office
  fingerprint_mismatch io_error nothing_to_undo internal
- verify report: `{passed, checks[{name, status: pass|warn|fail|skipped, detail, locations[], options[]}]}`
- xlsx ops: the op schema is the reference (fields, an example and the rules of each op).
  One thing it does not list: `set_number_format` takes an Excel format code or a preset
  (`general`, `integer`, `decimal2`, `currency`, `currency0`, `percent`, `percent2`, `date`,
  `text`).

## MCP (binary `lumeo-xlsx-mcp`, stdio; `claude mcp add lumeo-xlsx -- lumeo-xlsx-mcp`)

Tool results are JSON text. Refusals are tool errors with text `{"refusal": {...}}`. The
server's instructions and tool descriptions carry the editing loop, how to read a receipt and
how to act on each refusal; a client needs nothing else.

- `open {path, trusted_limits?}` -> `{doc_id, format, revision, path, outline}`
- `create {path, sheets?=["Sheet1"], overwrite?=false, created?}` -> same as open; writes a new empty .xlsx (refused if the file exists)
- `outline {doc_id, budget?=2000}` -> `{revision, outline}`
- `read {doc_id, target, offset?=0, limit?=200}`
- `find {doc_id, query, options?: {in: values|formulas|both, case_sensitive, limit, part}}`
- `explain {doc_id, target}`
- `plan {doc_id, ops}` -> `{receipt, summary, revision}`
- `commit {doc_id, ops, expect?}` -> `{receipt, summary, revision}`
- `verify {doc_id}` -> verify report
- `undo {doc_id, steps?=1}` -> `{revision}`
- `save {doc_id, path?}` -> `{saved, bytes, fingerprint, revision}`
- `close {doc_id}`
- `op_schema {doc_id}`

## Python (package `lumeo-xlsx`, module `lumeo_xlsx`)

- `lumeo_xlsx.open(path, trusted=False) -> Document`
- `lumeo_xlsx.create(path, sheets=None, overwrite=False, created=None) -> Document` (new empty .xlsx, written at once)
- `Document`: `outline(budget=2000)`, `read(target, offset=0, limit=200)`, `find(query, **options; in_=...)`,
  `explain(target)`, `plan(ops)`, `commit(ops, expect=None)`, `verify()`, `undo(steps=1) -> revision`,
  `save(path=None)`, `op_schema()`; properties `revision`, `format`, `path`. Returns dicts/lists.
- `lumeo_xlsx.Refusal(Exception)`: `kind`, `where_`, `why`, `retryable`, `options`, `to_dict()`

## Rust (crate `lumeo-office`, the facade; internal, not on crates.io)

- `open(path, Limits) -> Result<Session>`; `open_bytes(bytes, ext)`; `open_bytes_with(bytes, ext, Limits)`
- `create(path, "xlsx", sheets, &CreateOptions{overwrite, created}) -> Result<Session>`; `create_in_memory(format, sheets, created)`
- `lumeo_xlsx::XlsxEngine::new_blank(sheets)` / `new_blank_with(sheets, created)`
- `register_engine(ext, fn(Package) -> Result<Box<dyn FormatEngine>>)`; `registered_extensions()`
- `check(path, Limits)`; `op_schema(ext)`; `GenericEngine`
- `Session` (lumeo-core): `revision`, `plan`, `commit(ops, expect)`, `undo`, `verify`, `save(path)`, `engine()`
- `FormatEngine`: `format`, `outline(budget)`, `read(target, offset, limit)`, `find(query, options)`, `explain(target)`, `apply`, `verify`, `op_schema`
