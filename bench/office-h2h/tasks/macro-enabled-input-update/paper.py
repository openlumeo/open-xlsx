"""paper-xlsx 0.2.2: change Schedule!B2 from 200 to 250 in the .xlsm, keeping VBA."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src, keep_vba=True)
wb["Schedule"]["B2"] = 250
wb.save(out)
