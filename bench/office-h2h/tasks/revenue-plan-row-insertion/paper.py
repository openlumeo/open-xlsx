"""paper-xlsx 0.2.2: add Enterprise immediately before Total, following row 6.

Insert the row inside the product block (before Growth, row 6) so every range
over the block (name, validation, conditional format, chart, totals) grows to
cover it, then write Growth back into row 6 and Enterprise into row 7. Row 6
keeps Growth's original cell formats (copied from the shifted row).
"""
import sys

from openpyxl import load_workbook
from openpyxl.preserve import copy_format

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
ws = wb["Revenue Plan"]
assert ws["A7"].value == "Total"
print("remap:", ws.insert_rows(6, 1))
# Growth is now row 7. Rebuild row 6 as Growth and row 7 as Enterprise.
for col in "ABCD":
    copy_format(ws, f"{col}7", f"{col}6")
ws["A6"], ws["B6"], ws["C6"], ws["D6"] = "Growth", 750, 14.0, "=B6*C6"
ws["A7"], ws["B7"], ws["C7"], ws["D7"] = "Enterprise", 1250, 18.0, "=B7*C7"
wb.save(out)
