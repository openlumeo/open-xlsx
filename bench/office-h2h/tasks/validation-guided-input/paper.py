"""paper-xlsx 0.2.2: move REQ-104 to the accepted stage from the list validation."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
ws = wb["Request"]
choices = ws.allowed_values("B3")
print("allowed:", choices)
# 'Workflow Stages'!B3 describes this stage as "Review passed; accepted for delivery".
assert "Ready for scheduling" in choices
ws["B3"] = "Ready for scheduling"
wb.save(out)
