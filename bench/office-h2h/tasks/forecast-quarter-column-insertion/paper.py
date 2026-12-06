"""paper-xlsx 0.2.2: insert Q2E between Q2 and Q3, total FY on Q2E instead of Q2, chart Q2E..Q4."""
import sys

from openpyxl import load_workbook

src, out = sys.argv[1], sys.argv[2]
wb = load_workbook(src)
ws = wb["Forecast"]
assert (ws["C1"].value, ws["D1"].value) == ("Q2", "Q3")
print("remap:", ws.insert_cols(4, 1))
ws["D1"] = "Q2E"
ws["D2"] = 119
ws["D3"] = "=D2*Drivers!$B$4"
ws["D4"] = 27
ws["D5"] = "Forecast"
for r in (2, 3, 4):
    ws[f"G{r}"] = f"=SUM(B{r},D{r}:F{r})"
chart = ws._charts[0]
print("series before:", chart.series[0].val.numRef.f, chart.series[0].cat.numRef.f)
chart.repoint(0, "'Forecast'!$D$4:$F$4")
# repoint() covers values only; the category axis has no public helper, so
# set the category reference on the loaded series model.
chart.series[0].cat.numRef.f = "'Forecast'!$D$1:$F$1"
wb.save(out)
