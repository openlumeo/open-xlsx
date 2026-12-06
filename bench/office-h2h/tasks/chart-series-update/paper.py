"""paper-xlsx 0.2.2: point the revenue series at Q2..Q4 (values and categories)."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
ws = wb["Model"]
chart = ws._charts[0]
ser = chart.series[0]
print("before:", ser.val.numRef.f, ser.cat.numRef.f if ser.cat.numRef else ser.cat.strRef.f)
chart.repoint(0, "Model!$C$2:$E$2")
# repoint() covers values only; set the category reference on the series model.
if ser.cat.numRef is not None:
    ser.cat.numRef.f = "Model!$C$1:$E$1"
else:
    ser.cat.strRef.f = "Model!$C$1:$E$1"
wb.save(out)
