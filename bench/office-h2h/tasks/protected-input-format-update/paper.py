"""paper-xlsx 0.2.2: apply Inputs!B2's input formatting to B3:B4 on the protected sheet."""
import sys

from openpyxl import load_workbook
from openpyxl.preserve import copy_format

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
copy_format(wb["Inputs"], "B2", "B3:B4")
wb.save(out)
