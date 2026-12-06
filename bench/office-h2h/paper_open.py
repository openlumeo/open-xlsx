"""Open (and, if it opens, save) one package with a Paper library; print JSON.

usage: paper_open.py {xlsx|docx|pptx} IN OUT
"""
import json
import sys
import time
import zipfile

kind, src, out = sys.argv[1:4]
t0 = time.perf_counter()
res = {"opened": False, "saved": False}
try:
    if kind == "xlsx":
        from openpyxl import load_workbook

        doc = load_workbook(src)
    elif kind == "docx":
        import docx

        doc = docx.Document(src)
    else:
        import pptx

        doc = pptx.Presentation(src)
    res["opened"] = True
    try:
        doc.save(out)
        res["saved"] = True
        with zipfile.ZipFile(out) as z:
            res["saved_parts"] = sorted(z.namelist())
    except Exception as exc:  # noqa: BLE001
        res["save_error"] = f"{type(exc).__name__}: {str(exc)[:300]}"
except Exception as exc:  # noqa: BLE001
    res["error"] = f"{type(exc).__name__}: {str(exc)[:300]}"
res["seconds"] = round(time.perf_counter() - t0, 3)
print(json.dumps(res))
