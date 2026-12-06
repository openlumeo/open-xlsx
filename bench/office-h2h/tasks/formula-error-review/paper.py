"""paper-xlsx 0.2.2: list cells reporting spreadsheet errors with scan_errors(); no save."""
import json
import sys
from pathlib import Path

from openpyxl import load_workbook
from openpyxl.preserve import scan_errors

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
found = scan_errors(wb)
print(found)
errors = []
for item in found:
    sheet, cell = item["address"].rsplit("!", 1)
    errors.append({"sheet": sheet, "cell": cell, "error": item["value"]})
Path(out).parent.mkdir(parents=True, exist_ok=True)
Path(out).write_text(json.dumps({"errors": errors}, indent=2) + "\n")
