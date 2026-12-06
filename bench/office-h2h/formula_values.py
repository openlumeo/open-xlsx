"""Measurement 2 (+5): formula values a non-calculating reader sees after an edit.

For each corpus workbook, make the same one-cell input edit with paper-xlsx
0.2.2 and with the Lumeo CLI, then read every formula cell of each output with
upstream openpyxl 3.1.5 (data_only=True) and classify its value:

  none     no cached value (reader gets None)
  correct  equals the value of a full recalculation of the edited workbook
  wrong    a value that differs from the recalculation (stale)
  unknown  no oracle could compute this cell

Oracle (truth), first available per cell:
  1. IronCalc 0.9.1 (through lumeo-calc, the bench tool ironcalc-oracle),
     run on the *paper-xlsx* output so the truth does not come from Lumeo's own
     write-back; cells lumeo-calc flags as untrustworthy are not used.
  2. the `formulas` Python package (independent pure-Python engine).
  3. for edits identical to a Paper task's edit: that task grader's
     `refreshed_values` (Paper's own expected recalculated values).
Agreement between the sources that cover a cell is reported.
LibreOffice is not installed on this machine, so it is not used.

Usage: python -I formula_values.py
"""

from __future__ import annotations

import ast
import json
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # -I drops the script dir
from common import (  # noqa: E402
    CORPUS,
    HERE,
    OPENPYXL_PY,
    PAPER_PY,
    REPO,
    RESULTS,
    TASKS_SRC,
    WORK,
    integrity,
    lumeo_bin,
    run,
    write_json,
)

FORMULAS_PY = HERE / "venvs" / "formulas" / "bin" / "python"
IRONCALC = REPO / "target" / "bench" / "release" / "ironcalc-oracle"

# file prefix -> (sheet, cell, new value, pivot source sheet for paper, same-as-task id)
EDITS = {
    "chart-series-update": ("Model", "B2", 105, None, None),
    "copy-format-extension": ("Inputs", "B3", 80, None, None),
    "cover-update-with-threaded-review": ("Cover", "D6", "Alex Chen", None, "cover-update-with-threaded-review"),
    "data-only-formula-custody": ("Model", "B2", 125, None, "data-only-formula-custody"),
    "discontinued-product-row-deletion": ("Product Plan", "B2", 300, None, None),
    "forecast-quarter-column-insertion": ("Forecast", "B2", 110, None, None),
    "formula-error-review": ("Close", "A7", "Reconciled (edited)", None, None),
    "formula-fed-pivot-update": ("FX", "B2", 1.2, "Source", "formula-fed-pivot-update"),
    "formula-repair-with-x14-validation": ("Summary", "B18", 150, None, None),
    "isolated-image-replacement": ("Model", "B2", 105, None, None),
    "operating-model-sheet-rename": ("Ops Model", "B2", 150, None, None),
    "pivot-source-edit-with-stale-cache": ("Source", "B2", 125, "Source", "pivot-source-edit-with-stale-cache"),
    "protected-input-format-update": ("Inputs", "B2", 1200, None, None),
    "regional-hiring-input-update": ("FY2027 Plan", "C4", 14, None, "regional-hiring-input-update"),
    "revenue-plan-row-insertion": ("Revenue Plan", "B5", 1100, None, None),
    "structured-reference-cache-invalidation": ("Inputs", "B2", 125, None, "structured-reference-cache-invalidation"),
    "validation-guided-input": ("Request", "B3", "Ready for scheduling", None, "validation-guided-input"),
}

NON_EXCEL = {"#N/IMPL", "#CIRC!", "#ERROR!"}


def quote(sheet: str) -> str:
    return sheet if sheet.replace("_", "").isalnum() else "'" + sheet.replace("'", "''") + "'"


def norm(v):
    """Comparable form: numbers as float, errors as '#CODE', else as is."""
    if isinstance(v, dict) and "error" in v:
        return str(v["error"]).upper()
    if isinstance(v, bool):
        return v
    if isinstance(v, (int, float)):
        return float(v)
    if isinstance(v, str) and v.startswith("#") and v.upper() == v:
        return v
    return v


def same(a, b) -> bool:
    a, b = norm(a), norm(b)
    if isinstance(a, float) and isinstance(b, float):
        return abs(a - b) <= 1e-9 * max(1.0, abs(a), abs(b))
    return a == b


def task_truth(task_id: str | None) -> dict:
    if not task_id:
        return {}
    src = (TASKS_SRC / task_id / "tests" / "grader.py").read_text()
    i = src.index("TASK = ")
    cfg = ast.literal_eval(src[i + 7 : src.index("\nimport hashlib", i)].strip())
    return cfg.get("formula_cache_invalidation", {}).get("refreshed_values", {})


def ironcalc(path: Path) -> dict:
    p = run([IRONCALC, path])
    d = json.loads(p.stdout)
    if "values" not in d:
        return {}
    flagged = {w.split(":")[0].split(" ")[0] for w in d.get("warnings", [])}
    whole_book = any("1904 date system" in w for w in d.get("warnings", []))
    out = {}
    for k, v in d["values"].items():
        if whole_book or k in flagged or v is None:
            continue
        if isinstance(v, dict) and v.get("error") in NON_EXCEL:
            continue
        out[k] = v
    return out


def formulas_lib(path: Path) -> dict:
    p = run([FORMULAS_PY, "-I", HERE / "formulas_oracle.py", path])
    try:
        d = json.loads(p.stdout.strip().splitlines()[-1])
    except (json.JSONDecodeError, IndexError):
        return {}
    if "__error__" in d:
        return {}
    return {k.upper(): v for k, v in d.items()}


def read_formulas(path: Path) -> dict:
    p = run([OPENPYXL_PY, "-I", HERE / "read_formulas.py", path])
    if p.returncode != 0:
        raise RuntimeError(p.stderr[-800:])
    return json.loads(p.stdout)


def classify(cells: dict, truth: dict, before: dict) -> dict:
    counts = {"formula_cells": len(cells), "none": 0, "none_already_in_input": 0,
              "correct": 0, "wrong": 0, "unknown": 0}
    wrong = []
    for k, c in cells.items():
        v = c["value"]
        if v is None:
            counts["none"] += 1
            if k in before and before[k]["value"] is None:
                counts["none_already_in_input"] += 1
        elif k not in truth:
            counts["unknown"] += 1
        elif same(v, truth[k]):
            counts["correct"] += 1
        else:
            counts["wrong"] += 1
            wrong.append({"cell": k, "read": v, "truth": truth[k]})
    counts["wrong_cells"] = wrong[:10]
    return counts


def main() -> int:
    base = WORK / "formula_values"
    if base.exists():
        shutil.rmtree(base)
    base.mkdir(parents=True)
    results = {}
    for src in sorted(CORPUS.glob("*.xlsx")):
        key = src.name.split("--")[0]
        sheet, cell, value, pivot_sheet, same_task = EDITS[key]
        d = base / key
        d.mkdir()
        row = {"edit": f"{sheet}!{cell} = {value!r}"}
        # paper-xlsx
        p_out = d / "paper.xlsx"
        args = [PAPER_PY, "-I", HERE / "paper_edit.py", src, p_out, sheet, cell, json.dumps(value)]
        if pivot_sheet:
            args.append(pivot_sheet)
        p = run(args)
        row["paper_status"] = "saved" if p.returncode == 0 and p_out.exists() else "error: " + p.stderr[-300:]
        # Lumeo
        l_out = d / "lumeo.xlsx"
        ops = d / "ops.json"
        ops.write_text(json.dumps([{"op": "set", "target": f"{quote(sheet)}!{cell}", "value": value}]))
        # --full: the complete receipt (the default output is the compact report)
        p = run([lumeo_bin(), "apply", src, "--ops", ops, "--out", l_out, "--full"])
        if p.returncode == 0 and l_out.exists():
            row["lumeo_status"] = "saved"
            warnings = json.loads(p.stdout)["receipt"]["warnings"]
            row["lumeo_warnings"] = [w for w in warnings if not w.startswith("new revision")]
        else:
            try:
                r = json.loads(p.stdout)["refusal"]
                row["lumeo_status"] = f"refused ({r['kind']}): {r['why'][:200]}"
            except Exception:
                row["lumeo_status"] = f"error exit {p.returncode}: {p.stdout[-200:]} {p.stderr[-200:]}"

        # truth
        ic = ironcalc(p_out) if p_out.exists() else {}
        fl = formulas_lib(p_out) if p_out.exists() else {}
        tt = task_truth(same_task)
        cells_in = read_formulas(src)
        row["input_formula_cells_without_cache"] = sum(1 for c in cells_in.values() if c["value"] is None)
        cells_ref = read_formulas(p_out) if p_out.exists() else cells_in
        truth, agree, disagree, sources = {}, 0, [], {"ironcalc": 0, "formulas": 0, "task_grader": 0}
        for k in cells_ref:
            cands = []
            if k in ic:
                cands.append(("ironcalc", ic[k]))
            if k.upper() in fl and fl[k.upper()] is not None:
                cands.append(("formulas", fl[k.upper()]))
            if k in tt:
                cands.append(("task_grader", tt[k]))
            if not cands:
                continue
            truth[k] = cands[0][1]
            sources[cands[0][0]] += 1
            if len(cands) > 1:
                if all(same(cands[0][1], c[1]) for c in cands[1:]):
                    agree += 1
                else:
                    disagree.append({"cell": k, "sources": cands})
        row["oracle"] = {"cells_with_truth": len(truth), "primary_source_counts": sources,
                         "multi_source_agree": agree, "multi_source_disagree": disagree}
        for lib, out in (("paper", p_out), ("lumeo", l_out)):
            if not out.exists():
                row[lib] = None
                continue
            cells = read_formulas(out)
            row[lib] = classify(cells, truth, cells_in)
            row[lib]["formulas_identical_to_paper_output"] = (
                {k: v["formula"] for k, v in cells.items()} == {k: v["formula"] for k, v in cells_ref.items()}
            )
            row[lib]["integrity"] = integrity(src, out)
        results[key] = row
        pl, lu = row.get("paper") or {}, row.get("lumeo") or {}
        print(f"{key:42s} formulas={pl.get('formula_cells', lu.get('formula_cells'))!s:3s} "
              f"paper none/correct/wrong={pl.get('none')}/{pl.get('correct')}/{pl.get('wrong')}  "
              f"lumeo none/correct/wrong={lu.get('none')}/{lu.get('correct')}/{lu.get('wrong')}  "
              f"[{row['lumeo_status'][:40]}]")
    write_json(RESULTS / "formula_values.json", results)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
