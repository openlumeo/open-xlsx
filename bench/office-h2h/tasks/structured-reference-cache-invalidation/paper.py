"""paper-xlsx 0.2.2: change the amount for item A (Inputs!B2) from 100 to 125."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
wb["Inputs"]["B2"] = 125
wb.save(out)
