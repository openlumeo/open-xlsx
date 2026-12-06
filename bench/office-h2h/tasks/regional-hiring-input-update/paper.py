"""paper-xlsx 0.2.2: set the FY2027 EMEA planned hires to 14."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
wb["FY2027 Plan"]["C4"] = 14
wb.save(out)
