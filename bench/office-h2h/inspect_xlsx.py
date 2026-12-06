"""Debug helper: print names, tables, validations and non-empty cells (formula + cached value).

Run with the upstream openpyxl venv: venvs/openpyxl/bin/python -I inspect_xlsx.py FILE...
"""

import sys

import openpyxl

for p in sys.argv[1:]:
    print("=====", p.split("/")[-1])
    wb = openpyxl.load_workbook(p)
    wbv = openpyxl.load_workbook(p, data_only=True)
    print("names:", {k: v.attr_text for k, v in wb.defined_names.items()})
    for ws in wb.worksheets:
        dvs = [(d.type, d.formula1, str(d.sqref)) for d in ws.data_validations.dataValidation]
        tables = {t: ws.tables[t].ref for t in ws.tables}
        print("--", ws.title, ws.dimensions, "tables:", tables, "protected:", ws.protection.sheet, "dv:", dvs)
        for row in ws.iter_rows():
            for c in row:
                if c.value is None:
                    continue
                s = f"  {c.coordinate}={c.value!r}"
                if isinstance(c.value, str) and c.value.startswith("="):
                    s += f" [{wbv[ws.title][c.coordinate].value!r}]"
                if c.number_format != "General":
                    s += f" fmt={c.number_format}"
                print(s)
