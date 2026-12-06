"""paper-xlsx 0.2.2: repair Summary!N18 to sum January..December (B18:M18)."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
wb["Summary"]["N18"] = "=SUM(B18:M18)"
wb.save(out)
