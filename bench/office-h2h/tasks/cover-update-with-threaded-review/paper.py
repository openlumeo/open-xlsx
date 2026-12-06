"""paper-xlsx 0.2.2: change the cover owner."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
wb["Cover"]["D6"] = "Alex Chen"
wb.save(out)
