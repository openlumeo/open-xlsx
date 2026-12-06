"""paper-xlsx 0.2.2: one perf operation on the large workbook: load, edit, save.

usage: paper_perf.py {set|insert10|rename} IN OUT
"""
import sys

from openpyxl import load_workbook

op, src, out = sys.argv[1:4]
wb = load_workbook(src)
if op == "set":
    wb["S05"]["B100"] = 999
elif op == "insert10":
    wb["S10"].insert_rows(2, 10)
elif op == "rename":
    wb["S10"].title = "Renamed Sheet"
else:
    raise SystemExit(f"unknown op {op}")
wb.save(out)
