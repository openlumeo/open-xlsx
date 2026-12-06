"""Generate synthetic test workbooks for lumeo-xlsx (no client data).

Run from the repo root:
    uv run --python 3.11 --with openpyxl python -I crates/lumeo-xlsx/tests/fixtures/make_fixtures.py

Output (committed, small):
    crates/lumeo-xlsx/tests/fixtures/ledger.xlsx

Workbooks that need hand-written XML (shared strings, rich text, shared
formulas, x14 extensions, large sheet counts) are built in Rust by
tests/common/mod.rs.
"""

import datetime
import os
import sys

from openpyxl import Workbook
from openpyxl.chart import BarChart, Reference
from openpyxl.formatting.rule import CellIsRule
from openpyxl.workbook.defined_name import DefinedName
from openpyxl.worksheet.datavalidation import DataValidation
from openpyxl.worksheet.table import Table, TableStyleInfo

HERE = os.path.dirname(os.path.abspath(sys.argv[0]))


def ledger():
    wb = Workbook()
    ws = wb.active
    ws.title = "Model"
    ws.append(["Metric", "Q1", "Q2", "Q3", "Q4", "FY"])
    ws.append(["Revenue", 100, 110, 120, 130, "=SUM(B2:E2)"])
    ws.append(["Costs", 60, 65, 70, 75, "=SUM(B3:E3)"])
    ws.append(["EBITDA", "=B2-B3", "=C2-C3", "=D2-D3", "=E2-E3", "=SUM(B4:E4)"])
    ws.append(["Margin", "=B4/B2", "=C4/C2", "=D4/D2", "=E4/E2", "=F4/F2"])
    ws.append(["EBITDA", 1, 2, 3, 4, None])  # duplicate label on purpose
    ws.append(["Total", "=SUM(B2:B3)", 175, "=SUM(D2:D3)", "=SUM(E2:E3)", "=SUM(F2:F3)"])
    ws["H1"] = "Approved"
    ws["H2"] = True
    ws["H3"] = False
    ws["A9"] = "Report date"
    ws["B9"] = datetime.date(2024, 3, 31)
    ws["B9"].number_format = "yyyy-mm-dd"
    ws["A10"] = "Notes"
    ws.merge_cells("A12:C13")
    ws["A12"] = "Merged note"
    wb.defined_names["TaxRate"] = DefinedName("TaxRate", attr_text="Rates!$B$2")
    wb.defined_names["FYRevenue"] = DefinedName("FYRevenue", attr_text="Model!$F$2")
    wb.defined_names["Quarters"] = DefinedName("Quarters", attr_text="Model!$B$1:$E$1")
    ws.print_area = "A1:F7"
    dv = DataValidation(type="whole", operator="greaterThan", formula1="0")
    dv.add("B2:E3")
    ws.add_data_validation(dv)
    ws.conditional_formatting.add("B4:E4", CellIsRule(operator="lessThan", formula=["$B$2*0.1"]))
    ch = BarChart()
    ch.title = "Revenue"
    ch.add_data(Reference(ws, min_col=2, max_col=5, min_row=2, max_row=2), from_rows=True, titles_from_data=False)
    ch.set_categories(Reference(ws, min_col=2, max_col=5, min_row=1, max_row=1))
    ws.add_chart(ch, "J2")

    rates = wb.create_sheet("Rates")
    rates.append(["Rate", "Value"])
    rates.append(["Tax", 0.25])
    rates.append(["Tax on FY", "=FYRevenue*TaxRate"])

    sales = wb.create_sheet("Sales")
    sales.append(["Region", "Units", "Price", "Revenue"])
    sales.append(["North", 10, 5, "=Sales[[#This Row],[Units]]*Sales[[#This Row],[Price]]"])
    sales.append(["South", 20, 4, "=Sales[[#This Row],[Units]]*Sales[[#This Row],[Price]]"])
    sales.append(["East", 30, 3, "=Sales[[#This Row],[Units]]*Sales[[#This Row],[Price]]"])
    sales["F1"] = "Total revenue"
    sales["F2"] = "=SUM(Sales[Revenue])"
    t = Table(displayName="Sales", ref="A1:D4")
    t.tableStyleInfo = TableStyleInfo(name="TableStyleMedium9", showRowStripes=True)
    sales.add_table(t)

    tb = wb.create_sheet("TB")
    tb.append(["Account", "Debit", "Credit"])
    tb.append(["Cash", 1000, None])
    tb.append(["Revenue", None, 1500])
    tb.append(["Expenses", 400, None])
    tb.append(["Total", "=SUM(B2:B4)", "=SUM(C2:C4)"])

    summary = wb.create_sheet("Q3 Model")
    summary["A1"] = "FY revenue"
    summary["B1"] = "=Model!F2"
    summary["A2"] = "Q3 EBITDA"
    summary["B2"] = "='Model'!D4"
    summary["A3"] = "Indirect"
    summary["B3"] = '=INDIRECT("Model!B2")'
    wb.save(os.path.join(HERE, "ledger.xlsx"))


ledger()
print("ok")
