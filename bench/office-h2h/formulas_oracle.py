"""Second, independent oracle: the `formulas` package (pure Python Excel calc).

usage: formulas_oracle.py FILE  ->  {"Sheet!A1": value | {"error": "#X"} | null}
Run in venvs/formulas. Keys use the sheet name as written in the workbook.
"""
import json
import sys

import formulas
import numpy as np

path = sys.argv[1]
try:
    xl = formulas.ExcelModel().loads(path).finish()
    sol = xl.calculate()
except Exception as exc:  # e.g. structured references are not supported
    print(json.dumps({"__error__": f"{type(exc).__name__}: {str(exc)[:300]}"}))
    raise SystemExit(0)
out = {}
for key, val in sol.items():
    # keys look like "'[book.xlsx]SHEET NAME'!A1" (sheet upper-cased by formulas)
    k = str(key)
    if "]" not in k or ":" in k.split("!")[-1]:
        continue
    sheet = k.split("]", 1)[1].rsplit("!", 1)[0].rstrip("'")
    cell = k.rsplit("!", 1)[1]
    v = val.value if hasattr(val, "value") else val
    try:
        v = np.asarray(v).ravel()[0]
    except Exception:
        pass
    if isinstance(v, (np.floating, np.integer)):
        v = float(v)
    elif isinstance(v, np.bool_):
        v = bool(v)
    elif isinstance(v, np.str_):
        v = str(v)
    elif v is not None and not isinstance(v, (int, float, str, bool)):
        v = {"error": str(v)}
    out[f"{sheet}!{cell}"] = v
print(json.dumps(out, default=str))
