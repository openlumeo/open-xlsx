"""paper-xlsx 0.2.2: replace the logo anchored at H20 with replacement-logo.png."""
import sys
from pathlib import Path

from openpyxl import load_workbook

src, out, fixtures = sys.argv[1], sys.argv[2], Path(sys.argv[3])
wb = load_workbook(src)
ws = wb["Model"]
print("replaced:", ws.replace_image("H20", fixtures / "replacement-logo.png"))
wb.save(out)
