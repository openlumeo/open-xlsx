---
name: lumeo-xlsx
description: Edit Excel (.xlsx) files with the lumeo-xlsx command line.
---

# lumeo-xlsx

Edit Excel files only with `lumeo-xlsx`: never unzip the XML or rebuild the file with another library. Output: one line of JSON.

## Commands

```sh
lumeo-xlsx outline book.xlsx
lumeo-xlsx read book.xlsx "'Order Log'!A3:D8"
lumeo-xlsx find book.xlsx Total
lumeo-xlsx explain book.xlsx "'Order Log'!D8"  # dependencies
lumeo-xlsx apply book.xlsx ops.json --out out/book.xlsx
lumeo-xlsx new out/new.xlsx --sheet Data '[{"op":"set_range","target":"Data!A1:B2","values":[["Item","Qty"],["Pens",4]]}]'
```

`read` targets: `Sheet!A1:D9`, `Sheet`, `table:Name`, `name:Name`, `styles:Sheet!A1:D9`, `part:NAME`, and lists: `names`, `tables`, `validations`, `conditional_formats`, `charts`, `images`, `pivots`, `errors`, `parts`.

OPS is a file or inline JSON. `apply` runs all ops or none, recalculates, verifies and saves to `--out` (or `--in-place`: overwrite the input). One `apply` with every op is enough; `plan` (same arguments) is an optional dry run.

## Ops

`ops.json`:

```json
[{"op":"insert_rows","sheet":"Order Log","before":8,"grow_adjacent":true},
 {"op":"set_range","target":"'Order Log'!A8:C8","values":[["Toner",6,45]]},
 {"op":"set_formula","target":"'Order Log'!D8","formula":"=B8*C8"}]
```

`target` is sheet-qualified. `?` = optional. `*` = also takes `acknowledge_protection?`. One op with an example: `lumeo-xlsx schema OP`.

- `set* {target, value}`, `set_formula* {target, formula}`, `set_range* {target, values}` (2D array)
- `insert_rows / insert_cols {sheet, before, count?, format_from?, grow_adjacent?}`: new cells copy the neighbour's format. Set `grow_adjacent: true` to add at the END of a list, so ranges ending just before it (`SUM`, names, validations, conditional formats, charts) grow too.
- `delete_rows / delete_cols {sheet, start, count?, allow_ref_errors?}`
- `rename_sheet {sheet, to}`, `add_sheet {name, after?}`, `delete_sheet {sheet, allow_ref_errors?}`
- `append_table_row {table, values}` (values: {column: value})
- `copy_format* {from, to, what?}`, `set_number_format* {target, format}`, `set_font {target, bold?, italic?}`
- `set_style* {target, bold?, italic?, underline?, strike?, font_name?, font_size?, font_color?, fill?, number_format?, horizontal?, vertical?, wrap?, border?, locked?, hidden?}`
- `set_column_width {sheet, col, width}`, `freeze_panes {sheet, cell}`
- `set_defined_name {name, refers_to, scope?}`, `delete_defined_name {name, scope?, allow_ref_errors?}`
- `set_validation_range / set_conditional_format_range {from, to, sheet?}`: `from` = the rule's current range
- `add_data_validation {target, type, values?, source?, operator?, formula1?, formula2?, allow_blank?, in_cell_dropdown?, show_input?, show_error?, error_style?, error_title?, error?, prompt_title?, prompt?}`
- `chart_repoint {chart, series, values?, categories?, name?}`: `chart` = part from `read charts`, `series` = index, ranges as `Sheet!$D$5:$D$7`
- `add_chart {sheet, anchor, type, series, title?, width_cm?, height_cm?, legend?}`, `replace_image {sheet, image, path?, data?}`

## Results

- `apply` prints what `changed` (your edits counted; what followed as `where before -> after`) and `warnings`: read them.
- Refused (exit 2, nothing written): `{"refusal":{kind, where, why, options}}`. `where` names the op (`ops[1]`); `options` hold corrected ops or the corrected command: run them as they are.
