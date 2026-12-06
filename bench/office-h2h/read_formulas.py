"""Upstream openpyxl 3.1.5 reader: formula cells and their data_only values, as JSON.

usage: read_formulas.py FILE  ->  {"Sheet!A1": {"formula": "=...", "value": <cached or null>}}
"""
import json
import sys

import openpyxl

path = sys.argv[1]
wf = openpyxl.load_workbook(path)
wv = openpyxl.load_workbook(path, data_only=True)
out = {}
for ws in wf.worksheets:
    for row in ws.iter_rows():
        for c in row:
            f = c.value
            if c.data_type == "f" or (isinstance(f, str) and f.startswith("=")):
                text = f if isinstance(f, str) else getattr(f, "text", str(f))
                v = wv[ws.title][c.coordinate].value
                if v is not None and not isinstance(v, (int, float, str, bool)):
                    v = str(v)
                out[f"{ws.title}!{c.coordinate}"] = {"formula": text, "value": v}
print(json.dumps(out))
