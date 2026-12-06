"""Generate the labelled workbooks for the block-detector test.

    <python with openpyxl 3.1> -I gen_suite.py        # writes suite/*.xlsx and suite/labels.json

Every workbook is built here from scratch (no downloads, no client data). Each case
states its ground truth by construction, before the detector ever sees the file:

    expect          blocks that are really there: sheet, axis (rows | cols), header, data,
                    totals (null when there is no totals record right after the data)
    not_confident   areas the detector must NOT report a confident block in, with the reason
    accept          for an expected block: "ambiguous" when declining is the right call for a
                    block that is real but breaks the uniformity rule (a blank cell, numbers
                    stored as text); such a case can score "ambiguous", never "correct"

Labelling rules (applied before running the detector, not fitted to it):
- A block is a run of records under a header in which every field is uniform. Records are rows
  (axis rows) or columns (axis cols).
- A grid that is uniform in both directions (labels down the side, like-typed number columns
  with labels on top) is a block in BOTH directions and is labelled twice.
- Totals are only the records right after the data that aggregate exactly the data. A total
  placed elsewhere (above the header, after a blank row) is not part of the block.
- "must not be confident" covers: blank record inside, subtotals inside, mixed formulas,
  merged cells in the header or the data, no header, hard-coded totals, a total that covers
  only part of the data, a repeated header inside, a second header line that holds numbers.
  When such an area is a clean block in the other direction, the label says so: the area gets
  `axis: rows` and the cols block is listed under `expect`.

scored by crates/lumeo-xlsx/tests/blocks_suite.rs (part of `cargo test`).
"""

from __future__ import annotations

import datetime as dt
import json
import sys
from pathlib import Path

from openpyxl import Workbook
from openpyxl.chart import BarChart, Reference
from openpyxl.formatting.rule import CellIsRule
from openpyxl.styles import Alignment, Font, PatternFill
from openpyxl.utils import get_column_letter as L
from openpyxl.workbook.defined_name import DefinedName
from openpyxl.worksheet.datavalidation import DataValidation
from openpyxl.worksheet.table import Table, TableStyleInfo

HERE = Path(__file__).resolve().parent
OUT = HERE / "suite"

PRODUCTS = ["Starter", "Growth", "Scale", "Enterprise", "Edu", "Partner", "Legacy", "Trial", "Plus", "Team"]
OWNERS = ["Ana", "Ben", "Chen", "Dee", "Eli", "Fay", "Gus", "Hoa", "Ivo", "Jun"]
CASES: list = []


def case(name: str, what: str):
    def deco(fn):
        CASES.append((name, what, fn))
        return fn
    return deco


def rng(c1: int, r1: int, c2: int, r2: int) -> str:
    return f"{L(c1)}{r1}:{L(c2)}{r2}"


def block(sheet: str, axis: str, header, data, totals=None, **extra) -> dict:
    d = {"sheet": sheet, "axis": axis, "header": header, "data": data, "totals": totals}
    d.update(extra)
    return d


def s1(ws, top: int, left: int = 1, n: int = 6, totals: bool = True, start: int = 0) -> dict:
    """Product | Units | Price | Revenue(=Units*Price), optional totals row. Header at `top`."""
    for k, h in enumerate(["Product", "Units", "Price", "Revenue"]):
        ws.cell(top, left + k, h)
    for i in range(n):
        r = top + 1 + i
        ws.cell(r, left, PRODUCTS[(start + i) % len(PRODUCTS)] + ("" if i < len(PRODUCTS) else f" {i}"))
        ws.cell(r, left + 1, 100 + 25 * ((start + i) % 17))
        ws.cell(r, left + 2, 10 + ((start + i) % 9))
        ws.cell(r, left + 3, f"={L(left + 1)}{r}*{L(left + 2)}{r}")
    first, last = top + 1, top + n
    out = {"header": rng(left, top, left + 3, top), "data": rng(left, first, left + 3, last), "totals": None,
           "first": first, "last": last, "left": left}
    if totals:
        t = last + 1
        ws.cell(t, left, "Total")
        ws.cell(t, left + 1, f"=SUM({L(left + 1)}{first}:{L(left + 1)}{last})")
        ws.cell(t, left + 3, f"=SUM({L(left + 3)}{first}:{L(left + 3)}{last})")
        out["totals"] = rng(left, t, left + 3, t)
    return out


def s2(ws, top: int, left: int = 1, n: int = 8) -> dict:
    """Item | Qty | Owner | Amount(=Qty*12), no totals. Header at `top`."""
    for k, h in enumerate(["Item", "Qty", "Owner", "Amount"]):
        ws.cell(top, left + k, h)
    for i in range(n):
        r = top + 1 + i
        ws.cell(r, left, f"Item {i + 1}")
        ws.cell(r, left + 1, 3 + (i * 7) % 11)
        ws.cell(r, left + 2, OWNERS[i % len(OWNERS)])
        ws.cell(r, left + 3, f"={L(left + 1)}{r}*12")
    return {"header": rng(left, top, left + 3, top), "data": rng(left, top + 1, left + 3, top + n), "totals": None,
            "first": top + 1, "last": top + n, "left": left}


def as_block(sheet: str, t: dict, **extra) -> dict:
    return block(sheet, "rows", t["header"], t["data"], t["totals"], **extra)


def new(title: str = "Data"):
    wb = Workbook()
    ws = wb.active
    ws.title = title
    return wb, ws


# ------------------------------------------------------------------ clean blocks

@case("clean-totals", "title, blank rows, header, 6 rows, totals row")
def _(name):
    wb, ws = new()
    ws["A1"] = "Revenue plan"
    t = s1(ws, 4)
    return wb, {"expect": [as_block("Data", t)]}


@case("clean-no-totals", "header in row 1, 8 rows, no totals")
def _(name):
    wb, ws = new()
    t = s2(ws, 1)
    return wb, {"expect": [as_block("Data", t)]}


@case("clean-offset", "block that starts at C6, with totals")
def _(name):
    wb, ws = new()
    t = s1(ws, 6, left=3, n=5)
    return wb, {"expect": [as_block("Data", t)]}


@case("clean-title-adjacent", "title directly above the header, no blank row")
def _(name):
    wb, ws = new()
    ws["A1"] = "Sales by product"
    t = s1(ws, 2, n=4)
    return wb, {"expect": [as_block("Data", t)]}


@case("clean-styled", "bold header, zebra fills, currency formats (styles differ per row)")
def _(name):
    wb, ws = new()
    t = s1(ws, 3, n=7)
    for c in range(1, 5):
        ws.cell(3, c).font = Font(bold=True)
        ws.cell(3, c).alignment = Alignment(horizontal="center")
    for r in range(t["first"], t["last"] + 1):
        if r % 2 == 0:
            for c in range(1, 5):
                ws.cell(r, c).fill = PatternFill("solid", fgColor="FFF2CC")
        ws.cell(r, 3).number_format = "$#,##0.00"
        ws.cell(r, 4).number_format = "$#,##0"
    ws.cell(t["first"] + 2, 2).font = Font(color="FF0000", italic=True)
    return wb, {"expect": [as_block("Data", t)]}


@case("clean-dates", "date column, text, number and a formula column; no totals")
def _(name):
    wb, ws = new("Invoices")
    for k, h in enumerate(["Date", "Customer", "Net", "VAT"]):
        ws.cell(1, 1 + k, h)
    for i in range(7):
        r = 2 + i
        ws.cell(r, 1, dt.date(2026, 1, 5) + dt.timedelta(days=9 * i)).number_format = "yyyy-mm-dd"
        ws.cell(r, 2, OWNERS[i])
        ws.cell(r, 3, 120.5 + 40 * i)
        ws.cell(r, 4, f"=C{r}*0.2")
    return wb, {"expect": [block("Invoices", "rows", "A1:D1", "A2:D8")]}


@case("clean-two-total-rows", "Total and Average rows right after the data")
def _(name):
    wb, ws = new()
    t = s1(ws, 2, n=5)
    a = t["last"] + 2
    ws.cell(a, 1, "Average")
    ws.cell(a, 2, f"=AVERAGE(B{t['first']}:B{t['last']})")
    ws.cell(a, 4, f"=AVERAGE(D{t['first']}:D{t['last']})")
    return wb, {"expect": [block("Data", "rows", t["header"], t["data"], rng(1, t["last"] + 1, 4, a))]}


@case("clean-subtotal-function", "totals row uses SUBTOTAL(9, ...)")
def _(name):
    wb, ws = new()
    t = s1(ws, 1, n=6, totals=False)
    r = t["last"] + 1
    ws.cell(r, 1, "Total")
    ws.cell(r, 2, f"=SUBTOTAL(9,B{t['first']}:B{t['last']})")
    ws.cell(r, 4, f"=SUBTOTAL(109,D{t['first']}:D{t['last']})")
    return wb, {"expect": [block("Data", "rows", t["header"], t["data"], rng(1, r, 4, r))]}


@case("clean-name-validation-cf", "defined name, data validation and conditional format over the data")
def _(name):
    wb, ws = new("Plan")
    t = s1(ws, 4, n=5)
    f, l = t["first"], t["last"]
    wb.defined_names["PlanRows"] = DefinedName("PlanRows", attr_text=f"Plan!$A${f}:$D${l}")
    dv = DataValidation(type="whole", operator="greaterThan", formula1="0")
    dv.add(f"B{f}:B{l}")
    ws.add_data_validation(dv)
    ws.conditional_formatting.add(f"D{f}:D{l}", CellIsRule(operator="greaterThan", formula=["3000"],
                                                         fill=PatternFill("solid", fgColor="C6EFCE")))
    return wb, {"expect": [as_block("Plan", t)]}


@case("clean-total-after-gap", "blank row between the data and a SUM that already covers the gap")
def _(name):
    wb, ws = new()
    t = s1(ws, 4, n=6, totals=False)
    r = t["last"] + 2
    ws.cell(r, 1, "Total")
    ws.cell(r, 2, f"=SUM(B{t['first']}:B{t['last'] + 1})")
    ws.cell(r, 4, f"=SUM(D{t['first']}:D{t['last'] + 1})")
    return wb, {"expect": [as_block("Data", t)], "note": "the detached total is a dependent, not a totals row"}


@case("clean-matrix-both-ways", "products x 12 months with a total column and a totals row: a block both ways")
def _(name):
    wb, ws = new("Matrix")
    ws.cell(1, 1, "Product")
    months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
    for k, m in enumerate(months):
        ws.cell(1, 2 + k, m)
    ws.cell(1, 14, "Year")
    for i in range(6):
        r = 2 + i
        ws.cell(r, 1, PRODUCTS[i])
        for k in range(12):
            ws.cell(r, 2 + k, 50 + 3 * i + 2 * k)
        ws.cell(r, 14, f"=SUM(B{r}:M{r})")
    ws.cell(8, 1, "Total")
    for c in range(2, 15):
        ws.cell(8, c, f"=SUM({L(c)}2:{L(c)}7)")
    return wb, {"expect": [block("Matrix", "rows", "A1:N1", "A2:N7", "A8:N8"),
                           block("Matrix", "cols", "A1:A8", "B1:M8", "N1:N8")]}


@case("clean-grid-both-ways", "metrics x quarters, numbers only, no totals: a block both ways")
def _(name):
    wb, ws = new("Model")
    for k, h in enumerate(["Metric", "Q1", "Q2", "Q3", "Q4"]):
        ws.cell(1, 1 + k, h)
    for i, m in enumerate(["Revenue", "Costs", "Headcount"]):
        ws.cell(2 + i, 1, m)
        for k in range(4):
            ws.cell(2 + i, 2 + k, 100 + 10 * k - 30 * i)
    return wb, {"expect": [block("Model", "rows", "A1:E1", "A2:E4"), block("Model", "cols", "A1:A4", "B1:E4")]}


@case("clean-5000-rows", "5,000 data rows with a totals row")
def _(name):
    wb, ws = new("Big")
    t = s1(ws, 1, n=5000)
    return wb, {"expect": [as_block("Big", t)]}


@case("clean-running-sum", "a running-sum column (=SUM(B$2:B2) copied down): the same relative formula")
def _(name):
    wb, ws = new("Ledger")
    for k, h in enumerate(["Entry", "Amount", "Balance"]):
        ws.cell(1, 1 + k, h)
    for i in range(9):
        r = 2 + i
        ws.cell(r, 1, f"Entry {i + 1}")
        ws.cell(r, 2, 40 - 7 * i)
        ws.cell(r, 3, f"=SUM(B$2:B{r})")
    return wb, {"expect": [block("Ledger", "rows", "A1:C1", "A2:C10")]}


@case("running-sum-row", "months as columns with a year-to-date row (=SUM($B2:B2) copied right)")
def _(name):
    wb, ws = new("KPI")
    ws["A1"] = "Metric"
    ws["A2"] = "Revenue"
    ws["A3"] = "Year to date"
    for k, m in enumerate(["Jan", "Feb", "Mar", "Apr", "May"]):
        c = 2 + k
        ws.cell(1, c, m)
        ws.cell(2, c, 30 + 4 * k)
        ws.cell(3, c, f"=SUM($B2:{L(c)}2)")
    return wb, {"expect": [block("KPI", "cols", "A1:A3", "B1:F3")],
                "note": "row 2 is one record with a running sum under it, not a rows block with a totals row"}


@case("two-number-columns-both-ways", "labels and two plain number columns, no formulas, no totals")
def _(name):
    wb, ws = new("Stock")
    for k, h in enumerate(["Warehouse", "On hand", "Reserved"]):
        ws.cell(1, 1 + k, h)
    for i, w in enumerate(["Lyon", "Porto", "Gdansk", "Turin", "Graz"]):
        ws.cell(2 + i, 1, w)
        ws.cell(2 + i, 2, 400 - 35 * i)
        ws.cell(2 + i, 3, 20 + 9 * i)
    return wb, {"expect": [block("Stock", "rows", "A1:C1", "A2:C6"), block("Stock", "cols", "A1:A6", "B1:C6")],
                "note": "judgement call: by the both-directions rule the two like-typed columns are also "
                        "records of a cols block (a third measure column can be added)"}


@case("stacked-different", "two different blocks stacked with a blank row between")
def _(name):
    wb, ws = new()
    a = s1(ws, 1, n=4)
    b = s2(ws, a["last"] + 4, n=5)
    return wb, {"expect": [as_block("Data", a), as_block("Data", b)]}


@case("stacked-same-schema", "two blocks with the same columns, each with header and totals, blank row between")
def _(name):
    wb, ws = new()
    ws["A1"] = "North"
    a = s1(ws, 2, n=4)
    ws.cell(a["last"] + 3, 1, "South")
    b = s1(ws, a["last"] + 4, n=3, start=4)
    return wb, {"expect": [as_block("Data", a), as_block("Data", b)]}


@case("side-by-side-same-height", "two blocks side by side with a blank column between")
def _(name):
    wb, ws = new()
    a = s1(ws, 2, left=1, n=5)
    b = s2(ws, 2, left=6, n=5)
    return wb, {"expect": [as_block("Data", a), as_block("Data", b)],
                "note": "detection is per block; add_row is refused for both (a sheet row insert cuts the other)"}


@case("side-by-side-different-height", "two blocks side by side, different heights")
def _(name):
    wb, ws = new()
    a = s1(ws, 2, left=1, n=3)
    b = s2(ws, 2, left=7, n=9)
    return wb, {"expect": [as_block("Data", a), as_block("Data", b)]}


@case("notes-under-totals", "text notes directly under the totals row")
def _(name):
    wb, ws = new()
    t = s1(ws, 1, n=5)
    ws.cell(t["last"] + 2, 1, "Note: prices exclude VAT.")
    ws.cell(t["last"] + 3, 1, "Source: finance, March close.")
    return wb, {"expect": [as_block("Data", t)]}


@case("notes-under-data", "a text note directly under the last data row (no totals)")
def _(name):
    wb, ws = new()
    t = s2(ws, 1, n=6)
    ws.cell(t["last"] + 1, 1, "Quantities are provisional.")
    return wb, {"expect": [as_block("Data", t)]}


@case("notes-around", "notes above and below, separated by blank rows")
def _(name):
    wb, ws = new()
    ws["A1"] = "Prepared by planning"
    ws["A2"] = "Draft 3"
    t = s1(ws, 5, n=4)
    ws.cell(t["last"] + 4, 2, "See the summary tab")
    return wb, {"expect": [as_block("Data", t)]}


@case("excel-table", "an Excel table (ListObject) with a calculated column")
def _(name):
    wb, ws = new("Sales")
    t = s1(ws, 1, n=5, totals=False)
    tab = Table(displayName="SalesTable", ref=f"A1:D{t['last']}")
    tab.tableStyleInfo = TableStyleInfo(name="TableStyleMedium9", showRowStripes=True)
    ws.add_table(tab)
    return wb, {"expect": [as_block("Sales", t, table="SalesTable")]}


@case("excel-table-totals", "an Excel table with a totals row")
def _(name):
    wb, ws = new("Sales")
    t = s1(ws, 3, n=4, totals=False)
    r = t["last"] + 1
    ws.cell(r, 1, "Total")
    ws.cell(r, 2, "=SUBTOTAL(109,OrdersTable[Units])")
    ws.cell(r, 4, "=SUBTOTAL(109,OrdersTable[Revenue])")
    tab = Table(displayName="OrdersTable", ref=f"A3:D{r}", totalsRowCount=1)
    tab._initialise_columns()
    tab.tableColumns[0].totalsRowLabel = "Total"
    tab.tableColumns[1].totalsRowFunction = "sum"
    tab.tableColumns[3].totalsRowFunction = "sum"
    ws.add_table(tab)
    return wb, {"expect": [block("Sales", "rows", t["header"], t["data"], rng(1, r, 4, r), table="OrdersTable")]}


def periods(ws, quarters, total: bool, margin: bool = True):
    """Metric labels in column A, one column per period, optional FY column."""
    ws.cell(1, 1, "Metric")
    n = len(quarters)
    for k, q in enumerate(quarters):
        ws.cell(1, 2 + k, q)
    rows = ["Revenue", "COGS", "Gross profit"] + (["Margin"] if margin else [])
    for i, m in enumerate(rows):
        ws.cell(2 + i, 1, m)
    for k in range(n):
        c = L(2 + k)
        ws.cell(2, 2 + k, 100 + 12 * k)
        ws.cell(3, 2 + k, 40 + 3 * k)
        ws.cell(4, 2 + k, f"={c}2-{c}3")
        if margin:
            ws.cell(5, 2 + k, f"={c}4/{c}2")
    last = 1 + len(rows)
    if total:
        t = L(2 + n)
        ws.cell(1, 2 + n, "FY")
        for r in (2, 3, 4):
            ws.cell(r, 2 + n, f"=SUM(B{r}:{L(1 + n)}{r})")
        if margin:
            ws.cell(5, 2 + n, f"={t}4/{t}2")
    return last, n


@case("periods-as-columns", "quarters as columns with an FY total column")
def _(name):
    wb, ws = new("Forecast")
    last, n = periods(ws, ["Q1", "Q2", "Q3", "Q4"], total=True)
    return wb, {"expect": [block("Forecast", "cols", f"A1:A{last}", f"B1:E{last}", f"F1:F{last}")]}


@case("periods-as-columns-no-total", "six months as columns, no total column")
def _(name):
    wb, ws = new("Monthly")
    last, n = periods(ws, ["Jan", "Feb", "Mar", "Apr", "May", "Jun"], total=False)
    return wb, {"expect": [block("Monthly", "cols", f"A1:A{last}", f"B1:G{last}")]}


@case("periods-with-chart", "quarters as columns, a chart over one row, a summary sheet reading the FY column")
def _(name):
    wb, ws = new("Forecast")
    last, n = periods(ws, ["Q1", "Q2", "Q3", "Q4"], total=True, margin=False)
    ch = BarChart()
    ch.add_data(Reference(ws, min_col=2, max_col=5, min_row=2, max_row=2), from_rows=True, titles_from_data=False)
    ch.set_categories(Reference(ws, min_col=2, max_col=5, min_row=1, max_row=1))
    ws.add_chart(ch, "H2")
    s = wb.create_sheet("Summary")
    s["A1"] = "FY revenue"
    s["B1"] = "=Forecast!F2"
    return wb, {"expect": [block("Forecast", "cols", f"A1:A{last}", f"B1:E{last}", f"F1:F{last}")]}


@case("hidden-rows", "two hidden rows inside the data")
def _(name):
    wb, ws = new()
    t = s1(ws, 2, n=7)
    ws.row_dimensions[5].hidden = True
    ws.row_dimensions[6].hidden = True
    return wb, {"expect": [as_block("Data", t)], "note": "hidden rows are ordinary records"}


@case("one-row-with-totals", "one data row framed by a header and a totals row")
def _(name):
    wb, ws = new()
    t = s1(ws, 3, n=1, totals=False)
    ws["A5"] = "Total"
    ws["B5"] = "=SUM(B4:B4)"
    ws["D5"] = "=SUM(D4:D4)"
    return wb, {"expect": [block("Data", "rows", "A3:D3", "A4:D4", "A5:D5")]}


@case("one-row-no-totals", "a header and one data row, nothing else")
def _(name):
    wb, ws = new()
    t = s1(ws, 1, n=1, totals=False)
    return wb, {"expect": [as_block("Data", t, accept="missed")],
                "note": "one record cannot show a pattern; not reporting it is the documented limit"}


@case("unrelated-chart", "a block next to a chart that plots another sheet")
def _(name):
    wb, ws = new()
    t = s1(ws, 2, n=5)
    o = wb.create_sheet("Other")
    for i in range(4):
        o.cell(1 + i, 1, f"K{i}")
        o.cell(1 + i, 2, 5 * i + 1)
    ch = BarChart()
    ch.add_data(Reference(o, min_col=2, min_row=1, max_row=4), titles_from_data=False)
    ch.set_categories(Reference(o, min_col=1, min_row=1, max_row=4))
    ws.add_chart(ch, "F2")
    return wb, {"expect": [as_block("Data", t)],
                "not_confident": [nc("Other", "A1:B4", "no header")]}


@case("chart-on-block", "a chart that plots the block's own rows, and a summary sheet")
def _(name):
    wb, ws = new("Plan")
    t = s1(ws, 4, n=4)
    ch = BarChart()
    ch.add_data(Reference(ws, min_col=4, min_row=t["first"], max_row=t["last"]), titles_from_data=False)
    ch.set_categories(Reference(ws, min_col=1, min_row=t["first"], max_row=t["last"]))
    ws.add_chart(ch, "F4")
    s = wb.create_sheet("Summary")
    s["A1"] = "Total revenue"
    s["B1"] = f"=Plan!D{t['last'] + 1}"
    s["A2"] = "Best product revenue"
    s["B2"] = f"=MAX(Plan!D{t['first']}:D{t['last']})"
    return wb, {"expect": [as_block("Plan", t)]}


@case("numeric-text-whole-column", "a quantity column where every number is stored as text")
def _(name):
    wb, ws = new()
    t = s2(ws, 1, n=6)
    for r in range(t["first"], t["last"] + 1):
        ws.cell(r, 2, str(10 + r))
        ws.cell(r, 4, 99.5 + r)
    return wb, {"expect": [as_block("Data", t)], "note": "uniform (all text); reported as text with a note"}


@case("totals-above-header", "the totals row sits above the header")
def _(name):
    wb, ws = new()
    ws["A1"] = "Total"
    ws["B1"] = "=SUM(B4:B9)"
    ws["D1"] = "=SUM(D4:D9)"
    t = s1(ws, 3, n=6, totals=False)
    return wb, {"expect": [as_block("Data", t)], "note": "the total above is a dependent, not a totals row"}


# ------------------------------------------------------------------ real blocks that break uniformity

@case("numeric-text-some-cells", "two numbers in a numeric column are stored as text")
def _(name):
    wb, ws = new()
    t = s2(ws, 1, n=8)
    ws.cell(4, 2, "17")
    ws.cell(7, 2, "4")
    return wb, {"expect": [as_block("Data", t, accept="ambiguous")]}


@case("blank-cell-in-column", "one missing value in a numeric column")
def _(name):
    wb, ws = new()
    t = s1(ws, 2, n=6)
    ws.cell(5, 3).value = None
    return wb, {"expect": [as_block("Data", t, accept="ambiguous")]}


@case("totals-between-header-and-data", "the totals row sits between the header and the data")
def _(name):
    wb, ws = new()
    for k, h in enumerate(["Product", "Units", "Price", "Revenue"]):
        ws.cell(1, 1 + k, h)
    ws["A2"] = "Total"
    ws["B2"] = "=SUM(B3:B8)"
    ws["D2"] = "=SUM(D3:D8)"
    for i in range(6):
        r = 3 + i
        ws.cell(r, 1, PRODUCTS[i])
        ws.cell(r, 2, 10 + i)
        ws.cell(r, 3, 4 + i)
        ws.cell(r, 4, f"=B{r}*C{r}")
    return wb, {"expect": [block("Data", "rows", "A1:D1", "A3:D8", accept="ambiguous")]}


@case("spacer-column-inside", "an empty spacer column inside the block")
def _(name):
    wb, ws = new()
    for k, h in [(1, "Product"), (2, "Units"), (4, "Price"), (5, "Revenue")]:
        ws.cell(1, k, h)
    for i in range(5):
        r = 2 + i
        ws.cell(r, 1, PRODUCTS[i])
        ws.cell(r, 2, 10 + i)
        ws.cell(r, 4, 4 + i)
        ws.cell(r, 5, f"=B{r}*D{r}")
    return wb, {"expect": [block("Data", "rows", "A1:E1", "A2:E6", accept="ambiguous")]}


@case("lone-row-same-pattern", "a clean block and, far below, one loose row with the same pattern")
def _(name):
    wb, ws = new()
    t = s2(ws, 1, n=5)
    r = 20
    ws.cell(r, 1, "Example")
    ws.cell(r, 2, 1)
    ws.cell(r, 3, "Nobody")
    ws.cell(r, 4, f"=B{r}*12")
    return wb, {"expect": [as_block("Data", t, accept="ambiguous")]}


@case("text-only-table", "a header and rows that are all text")
def _(name):
    wb, ws = new("People")
    for k, h in enumerate(["Name", "Team", "Email"]):
        ws.cell(1, 1 + k, h).font = Font(bold=True)
    for i in range(6):
        ws.cell(2 + i, 1, OWNERS[i])
        ws.cell(2 + i, 2, ["Ops", "Sales"][i % 2])
        ws.cell(2 + i, 3, f"{OWNERS[i].lower()}@example.test")
    return wb, {"expect": [block("People", "rows", "A1:C1", "A2:C7", accept="missed")],
                "note": "documented limit: a block needs one non-text field"}


@case("merged-group-header-above", "a merged group header above an intact header row")
def _(name):
    wb, ws = new()
    ws["B1"] = "Volume"
    ws.merge_cells("B1:C1")
    t = s1(ws, 2, n=5)
    return wb, {"expect": [as_block("Data", t, accept="ambiguous")]}


# ------------------------------------------------------------------ must not be confident

def nc(sheet: str, area: str, why: str, axis: str = "") -> dict:
    d = {"sheet": sheet, "range": area, "why": why}
    if axis:
        d["axis"] = axis
    return d


@case("blank-row-inside-with-totals", "a blank row in the middle; the totals cover both halves")
def _(name):
    wb, ws = new()
    for k, h in enumerate(["Product", "Units", "Price", "Revenue"]):
        ws.cell(1, 1 + k, h)
    rows = [2, 3, 4, 6, 7, 8]
    for i, r in enumerate(rows):
        ws.cell(r, 1, PRODUCTS[i])
        ws.cell(r, 2, 10 + i)
        ws.cell(r, 3, 4 + i)
        ws.cell(r, 4, f"=B{r}*C{r}")
    ws["A9"] = "Total"
    ws["B9"] = "=SUM(B2:B8)"
    ws["D9"] = "=SUM(D2:D8)"
    return wb, {"not_confident": [nc("Data", "A1:D9", "blank row inside")]}


@case("blank-row-inside-no-totals", "a blank row in the middle, no totals")
def _(name):
    wb, ws = new()
    for k, h in enumerate(["Item", "Qty", "Owner", "Amount"]):
        ws.cell(1, 1 + k, h)
    for i, r in enumerate([2, 3, 4, 5, 7, 8, 9]):
        ws.cell(r, 1, f"Item {i}")
        ws.cell(r, 2, 3 + i)
        ws.cell(r, 3, OWNERS[i])
        ws.cell(r, 4, f"=B{r}*12")
    return wb, {"not_confident": [nc("Data", "A1:D9", "blank row inside")]}


@case("blank-row-inside-5000", "5,000 rows with one blank row in the middle")
def _(name):
    wb, ws = new("Big")
    for k, h in enumerate(["Item", "Qty", "Owner", "Amount"]):
        ws.cell(1, 1 + k, h)
    for i in range(5001):
        r = 2 + i
        if r == 2500:
            continue
        ws.cell(r, 1, f"Item {i}")
        ws.cell(r, 2, 1 + i % 13)
        ws.cell(r, 3, OWNERS[i % 10])
        ws.cell(r, 4, f"=B{r}*12")
    return wb, {"not_confident": [nc("Big", "A1:D5002", "blank row inside")]}


@case("subtotals-inside", "groups of rows each followed by a subtotal, then a grand total")
def _(name):
    wb, ws = new()
    for k, h in enumerate(["Product", "Units", "Price", "Revenue"]):
        ws.cell(1, 1 + k, h)
    r = 2
    subs = []
    for g in range(2):
        first = r
        for i in range(3):
            ws.cell(r, 1, PRODUCTS[g * 3 + i])
            ws.cell(r, 2, 10 + i + g)
            ws.cell(r, 3, 4 + i)
            ws.cell(r, 4, f"=B{r}*C{r}")
            r += 1
        ws.cell(r, 1, "Subtotal")
        ws.cell(r, 2, f"=SUM(B{first}:B{r - 1})")
        ws.cell(r, 4, f"=SUM(D{first}:D{r - 1})")
        subs.append(r)
        r += 1
    ws.cell(r, 1, "Grand total")
    ws.cell(r, 2, f"=B{subs[0]}+B{subs[1]}")
    ws.cell(r, 4, f"=D{subs[0]}+D{subs[1]}")
    return wb, {"not_confident": [nc("Data", f"A1:D{r}", "subtotals inside")]}


@case("subtotals-with-group-labels", "group label rows, data rows, subtotals")
def _(name):
    wb, ws = new()
    for k, h in enumerate(["Product", "Units", "Price", "Revenue"]):
        ws.cell(1, 1 + k, h)
    r = 2
    for g, label in enumerate(["North", "South"]):
        if g:
            ws.cell(r, 1, label)
            r += 1
        first = r
        for i in range(3):
            ws.cell(r, 1, PRODUCTS[g * 3 + i])
            ws.cell(r, 2, 10 + i + g)
            ws.cell(r, 3, 4 + i)
            ws.cell(r, 4, f"=B{r}*C{r}")
            r += 1
        ws.cell(r, 1, "Subtotal")
        ws.cell(r, 2, f"=SUM(B{first}:B{r - 1})")
        ws.cell(r, 4, f"=SUM(D{first}:D{r - 1})")
        r += 1
    return wb, {"not_confident": [nc("Data", f"A1:D{r - 1}", "subtotals inside")]}


def s1_with(ws, change):
    t = s1(ws, 1, n=7)
    change(ws, t)
    return t


@case("mixed-formula-middle", "one row holds a typed number where the others have the formula")
def _(name):
    wb, ws = new()
    t = s1_with(ws, lambda ws, t: ws.cell(5, 4, 1234))
    return wb, {"not_confident": [nc("Data", "A1:D9", "mixed formulas in a column")]}


@case("mixed-formula-last", "the last row uses a different formula (a discount)")
def _(name):
    wb, ws = new()
    t = s1_with(ws, lambda ws, t: ws.cell(t["last"], 4, f"=B{t['last']}*C{t['last']}*0.9"))
    return wb, {"not_confident": [nc("Data", "A1:D9", "mixed formulas in a column")]}


@case("mixed-formula-first", "the first row uses a different formula")
def _(name):
    wb, ws = new()
    t = s1_with(ws, lambda ws, t: ws.cell(t["first"], 4, f"=B{t['first']}*C{t['first']}+50"))
    return wb, {"not_confident": [nc("Data", "A1:D9", "mixed formulas in a column")]}


@case("merged-cells-inside", "two data cells merged vertically")
def _(name):
    wb, ws = new()
    t = s1(ws, 1, n=6)
    ws.cell(4, 1).value = None
    ws.merge_cells("A3:A4")
    return wb, {"not_confident": [nc("Data", "A1:D8", "merged cells inside")]}


@case("merged-header-cells", "a header label merged over two columns")
def _(name):
    wb, ws = new()
    ws["A1"] = "Product"
    ws["B1"] = "Volume and price"
    ws.merge_cells("B1:C1")
    ws["D1"] = "Revenue"
    for i in range(5):
        r = 2 + i
        ws.cell(r, 1, PRODUCTS[i])
        ws.cell(r, 2, 10 + i)
        ws.cell(r, 3, 4 + i)
        ws.cell(r, 4, f"=B{r}*C{r}")
    return wb, {"not_confident": [nc("Data", "A1:D6", "merged header cells")]}


@case("header-missing", "data starts in row 1, no header")
def _(name):
    wb, ws = new()
    for i in range(6):
        r = 1 + i
        ws.cell(r, 1, PRODUCTS[i])
        ws.cell(r, 2, 10 + i)
        ws.cell(r, 3, 4 + i)
        ws.cell(r, 4, f"=B{r}*C{r}")
    return wb, {"not_confident": [nc("Data", "A1:D6", "no header")]}


@case("header-missing-title-only", "a title, then data rows, no header row")
def _(name):
    wb, ws = new()
    ws["A1"] = "Stock count"
    for i in range(6):
        r = 2 + i
        ws.cell(r, 1, f"Item {i}")
        ws.cell(r, 2, 10 + i)
        ws.cell(r, 3, OWNERS[i])
        ws.cell(r, 4, f"=B{r}*12")
    return wb, {"not_confident": [nc("Data", "A1:D7", "no header")]}


@case("hard-coded-totals", "the Total row holds typed numbers, not formulas")
def _(name):
    wb, ws = new()
    for k, h in enumerate(["Region", "Units", "Note"]):
        ws.cell(1, 1 + k, h)
    data = [("North", 120, "ok"), ("South", 80, "late"), ("East", 60, "ok"), ("West", 95, "ok")]
    for i, (a, b, c) in enumerate(data):
        ws.cell(2 + i, 1, a)
        ws.cell(2 + i, 2, b)
        ws.cell(2 + i, 3, c)
    ws["A6"] = "Total"
    ws["B6"] = 355
    ws["C6"] = "all regions"
    return wb, {"not_confident": [nc("Data", "A1:C6", "hard-coded totals look like a data row")]}


@case("partial-totals", "the totals row sums only the first four of six rows")
def _(name):
    wb, ws = new()
    t = s1(ws, 1, n=6, totals=False)
    ws["A8"] = "Total"
    ws["B8"] = "=SUM(B2:B5)"
    ws["D8"] = "=SUM(D2:D5)"
    return wb, {"not_confident": [nc("Data", "A1:D8", "the total covers only part of the rows")]}


@case("repeated-header-inside", "the header row is repeated in the middle; the total covers everything")
def _(name):
    wb, ws = new()
    r = 1
    for g in range(2):
        for k, h in enumerate(["Product", "Units", "Price", "Revenue"]):
            ws.cell(r, 1 + k, h)
        r += 1
        for i in range(4):
            ws.cell(r, 1, PRODUCTS[g * 4 + i])
            ws.cell(r, 2, 10 + i + g)
            ws.cell(r, 3, 4 + i)
            ws.cell(r, 4, f"=B{r}*C{r}")
            r += 1
    ws.cell(r, 1, "Total")
    ws.cell(r, 2, f"=SUM(B2:B{r - 1})")
    ws.cell(r, 4, f"=SUM(D2:D{r - 1})")
    return wb, {"not_confident": [nc("Data", f"A1:D{r}", "two candidates under one total")]}


def second_header(ws, second, bold: bool = False, totals: bool = False):
    """Region | Actual | Actual | Budget, then a second header line of numbers, then 4 regions."""
    for k, h in enumerate(["Region", "Actual", "Actual", "Budget"]):
        ws.cell(1, 1 + k, h).font = Font(bold=bold)
    for k, v in enumerate(second):
        ws.cell(2, 1 + k, v).font = Font(bold=bold)
    for i, region in enumerate(["North", "South", "East", "West"]):
        ws.cell(3 + i, 1, region)
        for k in range(3):
            ws.cell(3 + i, 2 + k, 40 + 7 * i + 3 * k)
    if totals:
        ws["A7"] = "Total"
        for c in "BCD":
            ws[f"{c}7"] = f"=SUM({c}3:{c}6)"
    last = 7 if totals else 6
    return [block("Data", "cols", f"A1:A{last}", f"B1:D{last}")], [
        nc("Data", f"A1:D{last}", "row 2 is a second header line, not a record", axis="rows")]


@case("second-header-years", "a second header line of years (2023, 2024, 2025), no formatting, no totals")
def _(name):
    wb, ws = new()
    expect, nots = second_header(ws, ["Year", 2023, 2024, 2025])
    return wb, {"expect": expect, "not_confident": nots,
                "note": "rows 2:6 share one pattern, so only the consecutive years give row 2 away; "
                        "by columns it is a clean block"}


@case("second-header-years-totals", "a second header line of years; the totals skip it")
def _(name):
    wb, ws = new()
    expect, nots = second_header(ws, ["Year", 2023, 2024, 2025], totals=True)
    return wb, {"expect": expect, "not_confident": nots}


@case("second-header-styled", "a bold second header line of plain numbers (targets)")
def _(name):
    wb, ws = new()
    expect, nots = second_header(ws, ["Target", 50, 80, 65], bold=True)
    return wb, {"expect": expect, "not_confident": nots}


@case("second-header-name-skips-it", "a second header line of plain numbers; a defined name covers the rows below it")
def _(name):
    wb, ws = new()
    expect, nots = second_header(ws, ["Target", 50, 80, 65])
    wb.defined_names["RegionRows"] = DefinedName("RegionRows", attr_text="Data!$B$3:$D$6")
    return wb, {"expect": expect, "not_confident": nots}


@case("units-row-under-header", "a row of units (pcs, USD) between the header and the data")
def _(name):
    wb, ws = new()
    for k, h in enumerate(["Product", "Units", "Price", "Revenue"]):
        ws.cell(1, 1 + k, h)
    for k, u in [(2, "pcs"), (3, "USD"), (4, "USD")]:
        ws.cell(2, k, u)
    for i in range(5):
        r = 3 + i
        ws.cell(r, 1, PRODUCTS[i])
        ws.cell(r, 2, 10 + i)
        ws.cell(r, 3, 4 + i)
        ws.cell(r, 4, f"=B{r}*C{r}")
    ws["A8"] = "Total"
    ws["B8"] = "=SUM(B3:B7)"
    ws["D8"] = "=SUM(D3:D7)"
    return wb, {"expect": [block("Data", "rows", "A1:D1", "A3:D7", "A8:D8", accept="ambiguous")],
                "note": "two lines of labels: declining is right, the header would be the units"}


@case("key-value-sheet", "labels with unrelated values (number, text, date, formula): not a table")
def _(name):
    wb, ws = new("Settings")
    ws["A1"] = "Setting"
    ws["B1"] = "Value"
    ws["A2"] = "Tax rate"
    ws["B2"] = 0.2
    ws["A3"] = "Currency"
    ws["B3"] = "EUR"
    ws["A4"] = "Start"
    ws["B4"] = dt.date(2026, 1, 1)
    ws["B4"].number_format = "yyyy-mm-dd"
    ws["A5"] = "Gross factor"
    ws["B5"] = "=1+B2"
    ws["A6"] = "Approved"
    ws["B6"] = True
    return wb, {"not_confident": [nc("Settings", "A1:B6", "rows are not uniform")]}


@case("periods-spacer-column", "periods as columns with an empty spacer column inside")
def _(name):
    wb, ws = new("Forecast")
    ws["A1"] = "Metric"
    cols = [2, 3, 5, 6]
    for k, c in enumerate(cols):
        ws.cell(1, c, f"Q{k + 1}")
        ws.cell(2, c, 100 + 10 * k)
        ws.cell(3, c, 40 + 2 * k)
        ws.cell(4, c, f"={L(c)}2-{L(c)}3")
    for i, m in enumerate(["Revenue", "COGS", "Gross profit"]):
        ws.cell(2 + i, 1, m)
    ws["G1"] = "FY"
    for r in (2, 3, 4):
        ws.cell(r, 7, f"=SUM(B{r}:F{r})")
    return wb, {"not_confident": [nc("Forecast", "A1:G4", "blank column inside")]}


@case("periods-mixed-formula", "periods as columns; one quarter's formula row is a typed number")
def _(name):
    wb, ws = new("Forecast")
    last, n = periods(ws, ["Q1", "Q2", "Q3", "Q4"], total=True)
    ws["D4"] = 77
    return wb, {"not_confident": [nc("Forecast", f"A1:F{last}", "mixed formulas in a row")]}


def guide_book() -> Workbook:
    """The neutral workbook the agent guides use for their examples (guide-book.xlsx).

    It shares no sheet name, label or number with any benchmark task fixture, so the
    guides cannot leak a task's answer. crates/lumeo-cli/tests/guide*.rs run every
    command and op of the guides against it.
    """
    wb, ws = new("Order Log")
    ws["A1"] = "Office supplies"
    for k, h in enumerate(["Item", "Qty", "Unit cost", "Cost"]):
        ws.cell(3, 1 + k, h).font = Font(bold=True)
    for i, (item, qty, cost) in enumerate([("Paper", 40, 2.5), ("Ink", 12, 19), ("Staples", 30, 1.2), ("Folders", 25, 0.8)]):
        r = 4 + i
        ws.cell(r, 1, item)
        ws.cell(r, 2, qty)
        ws.cell(r, 3, cost).number_format = "0.00"
        ws.cell(r, 4, f"=B{r}*C{r}").number_format = "0.00"
    ws["A8"] = "Total"
    ws["B8"] = "=SUM(B4:B7)"
    ws["D8"] = "=SUM(D4:D7)"
    wb.defined_names["OrderRows"] = DefinedName("OrderRows", attr_text="'Order Log'!$A$4:$D$7")
    dv = DataValidation(type="whole", operator="greaterThan", formula1="0")
    dv.add("B4:B7")
    ws.add_data_validation(dv)
    ws.conditional_formatting.add("D4:D7", CellIsRule(operator="greaterThan", formula=["200"],
                                                     fill=PatternFill("solid", fgColor="FCE4D6")))
    ch = BarChart()
    ch.add_data(Reference(ws, min_col=4, min_row=4, max_row=7), titles_from_data=False)
    ch.set_categories(Reference(ws, min_col=1, min_row=4, max_row=7))
    ws.add_chart(ch, "F3")
    n = wb.create_sheet("Notes")
    n["A1"] = "Notes"
    n["A3"] = "Total cost"
    n["B3"] = "='Order Log'!D8"
    return wb


def main() -> int:
    guide_book().save(HERE / "guide-book.xlsx")
    OUT.mkdir(exist_ok=True)
    for old in OUT.glob("*.xlsx"):
        old.unlink()
    labels = []
    for k, (name, what, fn) in enumerate(CASES, 1):
        wb, truth = fn(name)
        fname = f"{k:02d}-{name}.xlsx"
        wb.save(OUT / fname)
        entry = {"file": fname, "what": what, "expect": truth.get("expect", []),
                 "not_confident": truth.get("not_confident", [])}
        if truth.get("note"):
            entry["note"] = truth["note"]
        labels.append(entry)
    (OUT / "labels.json").write_text(json.dumps({"cases": labels}, indent=1) + "\n")
    print(f"wrote {len(labels)} workbooks and labels.json to {OUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
