"""paper-xlsx 0.2.2: change Model!B2 from 100 to 125 (formula-preserving load)."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
wb["Model"]["B2"] = 125
wb.save(out)
