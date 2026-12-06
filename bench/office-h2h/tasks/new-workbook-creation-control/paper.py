"""paper-xlsx 0.2.2: create the quarterly revenue workbook from scratch."""
import sys
from pathlib import Path

from openpyxl import Workbook
from openpyxl.chart import BarChart, Reference
from openpyxl.styles import Font
from openpyxl.worksheet.datavalidation import DataValidation

out = sys.argv[2]
Path(out).parent.mkdir(parents=True, exist_ok=True)
wb = Workbook()
ws = wb.active
ws.title = "Summary"
for col, header in zip("ABCD", ["Quarter", "Revenue", "Margin", "Gross profit"]):
    ws[f"{col}1"] = header
    ws[f"{col}1"].font = Font(bold=True)
rows = [("Q1", 100000, 0.40), ("Q2", 120000, 0.42), ("Q3", 135000, 0.43), ("Q4", 150000, 0.45)]
for r, (q, rev, margin) in enumerate(rows, start=2):
    ws[f"A{r}"] = q
    ws[f"B{r}"] = rev
    ws[f"C{r}"] = margin
    ws[f"D{r}"] = f"=B{r}*C{r}"
    ws[f"B{r}"].number_format = "$#,##0"
    ws[f"C{r}"].number_format = "0%"
    ws[f"D{r}"].number_format = "$#,##0"
for col, width in zip("ABCD", (12, 14, 10, 14)):
    ws.column_dimensions[col].width = width
ws["A6"] = "Scenario"
ws["B6"] = "Base"
dv = DataValidation(type="list", formula1='"Base,Upside,Downside"', allow_blank=False)
ws.add_data_validation(dv)
dv.add("B6")
chart = BarChart()
chart.title = "Quarterly revenue"
chart.add_data(Reference(ws, min_col=2, min_row=2, max_row=5), titles_from_data=False)
chart.set_categories(Reference(ws, min_col=1, min_row=2, max_row=5))
ws.add_chart(chart, "F2")
wb.save(out)
