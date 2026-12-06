"""paper-xlsx 0.2.2: rename 'Ops Model' to 'Operating Model'."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
wb["Ops Model"].title = "Operating Model"
wb.save(out)
