"""paper-xlsx 0.2.2: delete the Legacy product row (row 3 of 'Product Plan')."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
ws = wb["Product Plan"]
assert ws["A3"].value == "Legacy", ws["A3"].value
print("remap:", ws.delete_rows(3, 1))
wb.save(out)
