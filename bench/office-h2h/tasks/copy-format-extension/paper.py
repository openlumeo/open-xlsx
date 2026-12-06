"""paper-xlsx 0.2.2: give Inputs!B3:B5 the formatting of B2 (style-only edit keeps caches)."""
import sys

from openpyxl import load_workbook
from openpyxl.preserve import copy_format

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
copy_format(wb["Inputs"], "B2", "B3:B5")
wb.save(out)
