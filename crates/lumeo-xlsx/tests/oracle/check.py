"""Independent oracle: reopen a workbook written by lumeo-xlsx with openpyxl
and check formulas, values, names and ranges against a JSON spec.

usage: check.py OUT.xlsx SPEC.json     exit 0 = ok, 3 = assertion failed
"""

import json
import sys
import warnings

warnings.simplefilter("ignore")

from openpyxl import load_workbook  # noqa: E402

path, spec_path = sys.argv[1], sys.argv[2]
spec = json.load(open(spec_path))
wb = load_workbook(path)
wbv = load_workbook(path, data_only=True)
errors = []


def split(addr):
    if addr.startswith("'"):
        i = addr.rindex("'!")
        return addr[1:i].replace("''", "'"), addr[i + 2:]
    s, a = addr.rsplit("!", 1)
    return s, a


if "sheetnames" in spec and wb.sheetnames != spec["sheetnames"]:
    errors.append(f"sheetnames {wb.sheetnames} != {spec['sheetnames']}")

for addr, exp in spec.get("cells", {}).items():
    sheet, a1 = split(addr)
    if sheet not in wb.sheetnames:
        errors.append(f"{addr}: sheet missing")
        continue
    v = wb[sheet][a1].value
    if not isinstance(v, (str, int, float, bool, type(None))):
        v = getattr(v, "text", str(v))
    if "formula" in exp and v != exp["formula"]:
        errors.append(f"{addr}: formula {v!r} != {exp['formula']!r}")
    if "value" in exp:
        e = exp["value"]
        if isinstance(e, (int, float)) and isinstance(v, (int, float)) and not isinstance(v, bool):
            if abs(v - e) > 1e-9:
                errors.append(f"{addr}: value {v!r} != {e!r}")
        elif v != e:
            errors.append(f"{addr}: value {v!r} != {e!r}")
    if "cached" in exp:
        c = wbv[sheet][a1].value
        e = exp["cached"]
        if isinstance(e, (int, float)) and isinstance(c, (int, float)):
            if abs(c - e) > 1e-9:
                errors.append(f"{addr}: cached {c!r} != {e!r}")
        elif c != e:
            errors.append(f"{addr}: cached {c!r} != {e!r}")

for name, exp in spec.get("names", {}).items():
    dn = wb.defined_names.get(name)
    got = dn.attr_text if dn is not None else None
    if got != exp:
        errors.append(f"name {name}: {got!r} != {exp!r}")

for sheet, exp in spec.get("print_area", {}).items():
    got = wb[sheet].print_area
    if got != exp:
        errors.append(f"print area {sheet}: {got!r} != {exp!r}")

for sheet, exp in spec.get("merged", {}).items():
    got = sorted(str(r) for r in wb[sheet].merged_cells.ranges)
    if got != sorted(exp):
        errors.append(f"merged {sheet}: {got} != {sorted(exp)}")

for sheet, exp in spec.get("validations", {}).items():
    got = sorted(str(dv.sqref) for dv in wb[sheet].data_validations.dataValidation)
    if got != sorted(exp):
        errors.append(f"validations {sheet}: {got} != {sorted(exp)}")

for sheet, exp in spec.get("validation_formulas", {}).items():
    got = sorted(str(dv.formula1) for dv in wb[sheet].data_validations.dataValidation)
    if got != sorted(exp):
        errors.append(f"validation formulas {sheet}: {got} != {sorted(exp)}")

for sheet, exp in spec.get("cf", {}).items():
    got = sorted(str(r.sqref) for r in wb[sheet].conditional_formatting)
    if got != sorted(exp):
        errors.append(f"conditional formats {sheet}: {got} != {sorted(exp)}")

tables = {}
for ws in wb.worksheets:
    for t in ws.tables.values():
        tables[t.name] = (ws.title, t.ref, [c.name for c in t.tableColumns])
for name, exp in spec.get("tables", {}).items():
    got = tables.get(name)
    if got is None or got[1] != exp["ref"] or ("columns" in exp and got[2] != exp["columns"]):
        errors.append(f"table {name}: {got} != {exp}")

for sheet, exp in spec.get("hyperlinks", {}).items():
    got = sorted((c.coordinate, c.hyperlink.location) for row in wb[sheet].iter_rows() for c in row if c.hyperlink)
    want = sorted((a, b) for a, b in exp)
    if got != want:
        errors.append(f"hyperlinks {sheet}: {got} != {want}")

def argb(color):
    if color is None or color.type != "rgb":
        return None
    return color.rgb


for addr, exp in spec.get("styles", {}).items():
    sheet, a1 = split(addr)
    c = wb[sheet][a1]
    got = {}
    for k in exp:
        if k == "number_format":
            got[k] = c.number_format
        elif k == "bold":
            got[k] = bool(c.font.b)
        elif k == "italic":
            got[k] = bool(c.font.i)
        elif k == "font_color":
            got[k] = argb(c.font.color)
        elif k == "font_size":
            got[k] = c.font.sz
        elif k == "fill":
            got[k] = argb(c.fill.fgColor) if c.fill.fill_type == "solid" else None
        elif k == "horizontal":
            got[k] = c.alignment.horizontal
        elif k == "border":
            got[k] = c.border.left.style
        elif k == "locked":
            got[k] = bool(c.protection.locked)
    if got != exp:
        errors.append(f"style {addr}: {got} != {exp}")

for sheet, exp in spec.get("row_heights", {}).items():
    for row, h in exp.items():
        got = wb[sheet].row_dimensions[int(row)].height
        if got != h:
            errors.append(f"row height {sheet}!{row}: {got} != {h}")

for sheet, exp in spec.get("col_widths", {}).items():
    for col, w in exp.items():
        got = wb[sheet].column_dimensions[col].width
        if got != w:
            errors.append(f"column width {sheet}!{col}: {got} != {w}")

for sheet, exp in spec.get("protected", {}).items():
    got = bool(wb[sheet].protection.sheet)
    if got != exp:
        errors.append(f"protection {sheet}: {got} != {exp}")

# "charts": {"Sheet": [{"chart": 0, "series": 0, "val": "'Model'!$C$2:$E$2",
#   "cat": "...", "val_cache": [110, null, 130]}]}  (cache: ptCount + pt idx/v)
for sheet, exp in spec.get("charts", {}).items():
    charts = wb[sheet]._charts
    for want in exp:
        k = want.get("chart", 0)
        if k >= len(charts):
            errors.append(f"chart {sheet}[{k}]: only {len(charts)} chart(s)")
            continue
        sers = charts[k].series
        n = want["series"]
        if n >= len(sers):
            errors.append(f"chart {sheet}[{k}] series {n}: only {len(sers)} series")
            continue
        ser = sers[n]
        for role in ("val", "cat"):
            src = getattr(ser, role)
            ref = None if src is None else (src.numRef or src.strRef)
            if role in want:
                got = None if ref is None else ref.f
                if got != want[role]:
                    errors.append(f"chart {sheet}[{k}] series {n} {role}: {got!r} != {want[role]!r}")
            key = f"{role}_cache"
            if key in want:
                cache = None if ref is None else getattr(ref, "numCache", None) or getattr(ref, "strCache", None)
                if want[key] is None:
                    if cache is not None:
                        errors.append(f"chart {sheet}[{k}] series {n} {key}: expected no cache")
                    continue
                if cache is None:
                    errors.append(f"chart {sheet}[{k}] series {n} {key}: no cache")
                    continue
                pts = [None] * (cache.ptCount or 0)
                for p in cache.pt:
                    pts[p.idx] = p.v
                exp_pts = want[key]
                same = len(pts) == len(exp_pts) and all(
                    (a is None and b is None) or (a is not None and b is not None and str(a) == str(b) or
                                                  (isinstance(b, (int, float)) and a is not None and abs(float(a) - b) < 1e-9))
                    for a, b in zip(pts, exp_pts))
                if not same:
                    errors.append(f"chart {sheet}[{k}] series {n} {key}: {pts} != {exp_pts}")

for addr, exp in spec.get("number_formats", {}).items():
    sheet, a1 = split(addr)
    got = wb[sheet][a1].number_format
    if got != exp:
        errors.append(f"{addr}: number format {got!r} != {exp!r}")

for addr, exp in spec.get("bold", {}).items():
    sheet, a1 = split(addr)
    got = bool(wb[sheet][a1].font.b)
    if got != exp:
        errors.append(f"{addr}: bold {got!r} != {exp!r}")

for sheet, exp in spec.get("column_widths", {}).items():
    for col, width in exp.items():
        got = wb[sheet].column_dimensions[col].width
        if got != width:
            errors.append(f"{sheet}!{col}: width {got!r} != {width!r}")

for sheet, exp in spec.get("freeze", {}).items():
    got = wb[sheet].freeze_panes
    if got != exp:
        errors.append(f"freeze {sheet}: {got!r} != {exp!r}")

# "chart_list": {"Sheet": [{"type", "title", "anchor", "values"}]}: charts as a whole
for sheet, exp in spec.get("chart_list", {}).items():
    charts = wb[sheet]._charts
    got = []
    for ch in charts:
        title = None
        if ch.title is not None and ch.title.tx is not None and ch.title.tx.rich is not None:
            title = "".join(r.t for p in ch.title.tx.rich.p for r in (p.r or []))
        anchor = ch.anchor._from
        got.append({
            "type": ch.tagname,
            "title": title,
            "anchor": [anchor.col, anchor.row],
            "values": [s.val.numRef.f for s in ch.series],
        })
    if got != exp:
        errors.append(f"charts {sheet}: {got!r} != {exp!r}")

if errors:
    print("\n".join(errors))
    sys.exit(3)
print("oracle ok")
