"""paper-xlsx 0.2.2: set one cell and save (used by formula_values.py).

usage: paper_edit.py IN OUT SHEET CELL JSON_VALUE [PIVOT_SOURCE_SHEET]

With PIVOT_SOURCE_SHEET, pivots whose cache reads that sheet are selected for
refresh-on-load, which paper-xlsx requires before it saves an edit that feeds
a pivot (it refuses otherwise).
"""
import json
import sys
import time

t0 = time.perf_counter()
from openpyxl import load_workbook  # noqa: E402

src, out, sheet, cell, value = sys.argv[1:6]
pivot_sheet = sys.argv[6] if len(sys.argv) > 6 else None
wb = load_workbook(src)
wb[sheet][cell] = json.loads(value)
if pivot_sheet:
    affected = []
    for ws in wb.worksheets:
        for pivot in ws._pivots:
            source = pivot.cache.cacheSource.worksheetSource
            if source is not None and source.sheet == pivot_sheet:
                affected.append(f"{ws.title}!{pivot.name}")
    wb.set_pivot_refresh_on_load(pivots=affected)
wb.save(out)
print(json.dumps({"seconds": time.perf_counter() - t0}))
