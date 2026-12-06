"""paper-xlsx 0.2.2: correct Source!B2 to 125; ask Excel to refresh the affected pivot cache.

paper-xlsx refuses to save a pivot-source edit unless the affected pivots are
selected for refresh-on-load, so select the pivots whose cache reads Source.
"""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
wb["Source"]["B2"] = 125
affected = []
for ws in wb.worksheets:
    for pivot in ws._pivots:
        source = pivot.cache.cacheSource.worksheetSource
        if source is not None and source.sheet == "Source":
            affected.append(f"{ws.title}!{pivot.name}")
print("refresh-on-load:", wb.set_pivot_refresh_on_load(pivots=affected))
wb.save(out)
