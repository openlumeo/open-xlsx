"""paper-xlsx 0.2.2: set FX!B2 to 1.2; ask Excel to refresh the pivot cache fed by Source.

Source!B2:B3 are formulas over FX!B2, so the revenue pivots summarize changed
data. Select only pivots whose cache reads the Source sheet (not the cost report).
"""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
wb["FX"]["B2"] = 1.2
affected = []
for ws in wb.worksheets:
    for pivot in ws._pivots:
        source = pivot.cache.cacheSource.worksheetSource
        if source is not None and source.sheet == "Source":
            affected.append(f"{ws.title}!{pivot.name}")
print("refresh-on-load:", wb.set_pivot_refresh_on_load(pivots=affected))
wb.save(out)
