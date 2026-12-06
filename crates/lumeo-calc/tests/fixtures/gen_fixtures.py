"""Generate the lumeo-calc test workbooks.

Run from the repo root:

    uv run --python 3.11 --with openpyxl python -I \
        crates/lumeo-calc/tests/fixtures/gen_fixtures.py crates/lumeo-calc/tests/fixtures

openpyxl writes formulas but cannot compute them, so cached values are
computed here in plain Python (an oracle independent of IronCalc) and injected
into the sheet XML afterwards. Expected values that are deliberately wrong or
missing are marked as such; the Rust tests rely on them.

Outputs (deterministic content; zip timestamps are fixed):
  whatif.xlsx     small model for recalc / evaluate / certify unit tests
  functions.xlsx  ~50 common functions with Python-computed cached values
"""

import datetime as dt
import io
import math
import re
import statistics
import sys
import zipfile
from pathlib import Path

from openpyxl import Workbook
from openpyxl.workbook.defined_name import DefinedName

ERR = object()  # marker for "cached value is an Excel error"


def serial(d):
    return (d - dt.date(1899, 12, 30)).days


def fmt_num(x):
    if isinstance(x, bool):
        raise TypeError
    if float(x).is_integer():
        return str(int(x))
    return repr(float(x))


def inject(xlsx_bytes, cached, shared=None):
    """cached: {sheet_xml_name: {cell_ref: value}}; value may be a number, str,
    bool, ("error", code) or None (leave without a cached value).
    shared: {sheet_xml_name: [(master_ref, ref_range, [child_refs])]} turns the
    listed cells into a shared-formula group (children lose their own text)."""
    src = zipfile.ZipFile(io.BytesIO(xlsx_bytes))
    out = io.BytesIO()
    dst = zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED)
    for info in src.infolist():
        data = src.read(info.filename)
        sheet_vals = cached.get(info.filename)
        sheet_shared = (shared or {}).get(info.filename, [])
        if sheet_vals is not None or sheet_shared:
            xml = data.decode("utf-8")
            for master, rng, children in sheet_shared:
                xml = re.sub(
                    r'(<c r="%s"[^>]*>)<f>' % master,
                    r'\1<f t="shared" ref="%s" si="0">' % rng,
                    xml,
                )
                for ch in children:
                    xml = re.sub(
                        r'(<c r="%s"[^>]*>)<f>[^<]*</f>' % ch,
                        r'\1<f t="shared" si="0"/>',
                        xml,
                    )
            for ref, val in (sheet_vals or {}).items():
                m = re.search(r'<c r="%s"([^>]*)>(<f[^>]*/>|<f[^>]*>[^<]*</f>)(<v\s*/>|<v>[^<]*</v>)?</c>' % ref, xml)
                if not m:
                    raise SystemExit(f"{info.filename}: no formula cell {ref}")
                attrs = re.sub(r'\s+t="[^"]*"', "", m.group(1))
                f = m.group(2)
                if val is None:
                    new = f'<c r="{ref}"{attrs}>{f}</c>'
                elif isinstance(val, tuple) and val[0] == "error":
                    new = f'<c r="{ref}"{attrs} t="e">{f}<v>{val[1]}</v></c>'
                elif isinstance(val, bool):
                    new = f'<c r="{ref}"{attrs} t="b">{f}<v>{int(val)}</v></c>'
                elif isinstance(val, str):
                    esc = val.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
                    new = f'<c r="{ref}"{attrs} t="str">{f}<v>{esc}</v></c>'
                else:
                    new = f'<c r="{ref}"{attrs}>{f}<v>{fmt_num(val)}</v></c>'
                xml = xml[: m.start()] + new + xml[m.end() :]
            data = xml.encode("utf-8")
        zi = zipfile.ZipInfo(info.filename, date_time=(2024, 1, 1, 0, 0, 0))
        zi.compress_type = zipfile.ZIP_DEFLATED
        dst.writestr(zi, data)
    dst.close()
    return out.getvalue()


def save(wb):
    buf = io.BytesIO()
    wb.save(buf)
    return buf.getvalue()


def whatif():
    wb = Workbook()
    ws = wb.active
    ws.title = "Inputs"
    ws["A1"], ws["B1"] = "Price", 12.5
    ws["A2"], ws["B2"] = "Qty", 8
    ws["A3"], ws["B3"] = "Total", "=B1*B2"
    ws["A4"], ws["B4"] = "Discount", "=IF(B3>50,B3*0.1,0)"
    ws["A5"], ws["B5"] = "Net", "=B3-B4"
    for r in range(1, 6):
        ws.cell(row=r, column=4, value=r)  # D1:D5 = 1..5
        ws.cell(row=r, column=5, value=f"=D{r}*10")  # E1:E5, made shared below
    s = wb.create_sheet("Summary Q1")
    s["A1"] = "=Inputs!B5*1.2"
    s["A2"] = "=ROUND(A1/7,2)"
    s["A3"] = '="Net: "&TEXT(Inputs!B5,"0.00")'
    s["A4"] = "=A1>100"
    s["A5"] = "=1/0"
    s["A6"] = '=FILTERXML("<a><b>5</b></a>","//b")'
    s["A7"] = "=Inputs!B3+1"
    s["A8"] = "=Inputs!B3*2"
    s["A9"] = "=SUM(Inputs!E1:E5)"

    price, qty = 12.5, 8
    total = price * qty
    disc = total * 0.1 if total > 50 else 0
    net = total - disc
    a1 = net * 1.2
    cached = {
        "xl/worksheets/sheet1.xml": {
            "B3": total,
            "B4": disc,
            "B5": net,
            **{f"E{r}": r * 10 for r in range(1, 6)},
        },
        "xl/worksheets/sheet2.xml": {
            "A1": a1,
            "A2": round(a1 / 7, 2),
            "A3": "Net: %.2f" % net,
            "A4": a1 > 100,
            "A5": ("error", "#DIV/0!"),
            "A6": 5,  # FILTERXML: IronCalc does not implement it
            "A7": 999,  # deliberately stale: the true value is total + 1
            "A8": None,  # no cached value
            "A9": sum(r * 10 for r in range(1, 6)),
        },
    }
    shared = {"xl/worksheets/sheet1.xml": [("E1", "E1:E5", ["E2", "E3", "E4", "E5"])]}
    return inject(save(wb), cached, shared)


def functions():
    A = [3, 7, 1, 9, 4, 6]
    B = ["apple", "banana", "cherry", "date", "elder", "fig"]
    C = [10, 20, 30, 40, 50, 60]
    wb = Workbook()
    d = wb.active
    d.title = "Data"
    for i in range(6):
        d.cell(row=i + 1, column=1, value=A[i])
        d.cell(row=i + 1, column=2, value=B[i])
        d.cell(row=i + 1, column=3, value=C[i])
    wb.defined_names["Rate"] = DefinedName("Rate", attr_text="0.07")
    f = wb.create_sheet("Funcs")

    rate = 0.05 / 12
    pmt = -(200000 * rate) / (1 - (1 + rate) ** -360)
    jan = [dt.date(2024, 1, 1) + dt.timedelta(days=i) for i in range(31)]
    cases = [
        ("SUM(Data!A1:A6)", sum(A)),
        ("AVERAGE(Data!A1:A6)", statistics.mean(A)),
        ("MIN(Data!A1:A6)", min(A)),
        ("MAX(Data!A1:A6)", max(A)),
        ("COUNT(Data!A1:A6)", len(A)),
        ("COUNTA(Data!B1:B6)", len(B)),
        ('COUNTIF(Data!A1:A6,">4")', sum(1 for a in A if a > 4)),
        ('SUMIF(Data!A1:A6,">4",Data!C1:C6)', sum(c for a, c in zip(A, C) if a > 4)),
        ("SUMPRODUCT(Data!A1:A6,Data!C1:C6)", sum(a * c for a, c in zip(A, C))),
        ("MEDIAN(Data!A1:A6)", statistics.median(A)),
        ("LARGE(Data!A1:A6,2)", sorted(A)[-2]),
        ("SMALL(Data!A1:A6,2)", sorted(A)[1]),
        ("STDEV(Data!A1:A6)", statistics.stdev(A)),
        ('VLOOKUP("date",Data!B1:C6,2,FALSE)', C[B.index("date")]),
        ('INDEX(Data!C1:C6,MATCH("cherry",Data!B1:B6,0))', C[B.index("cherry")]),
        ('_xlfn.XLOOKUP("fig",Data!B1:B6,Data!C1:C6)', C[B.index("fig")]),
        ('IFERROR(1/0,"none")', "none"),
        ("ROUND(PI(),4)", round(math.pi, 4)),
        ("ROUNDUP(3.14159,2)", 3.15),
        ("ROUNDDOWN(3.14159,2)", 3.14),
        ("ABS(-4.5)", 4.5),
        ("MOD(17,5)", 17 % 5),
        ("INT(-3.7)", math.floor(-3.7)),
        ("POWER(2,10)", 2**10),
        ("SQRT(144)", 12),
        ('UPPER("abc")', "ABC"),
        ('LEN("hello")', 5),
        ('LEFT("spreadsheet",5)', "spreadsheet"[:5]),
        ('MID("spreadsheet",7,5)', "spreadsheet"[6:11]),
        ('SUBSTITUTE("a-b-c","-","+")', "a+b+c"),
        ('TRIM("  x  y ")', "x y"),
        ('CONCATENATE("a","b",1)', "ab1"),
        ('TEXT(0.256,"0.0%")', "25.6%"),
        ('_xlfn.TEXTJOIN(",",TRUE,"a","","b")', "a,b"),
        ("DATE(2024,2,29)", serial(dt.date(2024, 2, 29))),
        ("YEAR(45351)", 2024),
        ("EOMONTH(DATE(2024,1,15),1)", serial(dt.date(2024, 2, 29))),
        ("EDATE(DATE(2024,1,31),1)", serial(dt.date(2024, 2, 29))),
        ("WEEKDAY(DATE(2024,2,29))", dt.date(2024, 2, 29).isoweekday() % 7 + 1),
        ("NETWORKDAYS(DATE(2024,1,1),DATE(2024,1,31))", sum(1 for x in jan if x.weekday() < 5)),
        ("PMT(0.05/12,360,200000)", pmt),
        ("NPV(0.1,100,200,300)", sum(v / 1.1 ** (i + 1) for i, v in enumerate([100, 200, 300]))),
        ("AND(TRUE,FALSE)", False),
        ("OR(TRUE,FALSE)", True),
        ("NOT(FALSE)", True),
        ('IF(Data!A1>2,"big","small")', "big" if A[0] > 2 else "small"),
        ('CHOOSE(2,"x","y","z")', "y"),
        ("ISNUMBER(Data!A1)", True),
        ("ISBLANK(Data!D1)", True),
        ('SUMIFS(Data!C1:C6,Data!A1:A6,">2",Data!A1:A6,"<8")', sum(c for a, c in zip(A, C) if 2 < a < 8)),
        ('COUNTIFS(Data!A1:A6,">2",Data!B1:B6,"<>fig")', sum(1 for a, b in zip(A, B) if a > 2 and b != "fig")),
        ('AVERAGEIF(Data!A1:A6,">4")', statistics.mean([a for a in A if a > 4])),
        ("Data!C1*Rate", C[0] * 0.07),
        ("NA()", ("error", "#N/A")),
        ('VLOOKUP("zzz",Data!B1:C6,2,FALSE)', ("error", "#N/A")),
        ('"x"+1', ("error", "#VALUE!")),
    ]
    vals = {}
    for i, (formula, expected) in enumerate(cases, start=1):
        f.cell(row=i, column=1, value=formula)
        f.cell(row=i, column=2, value="=" + formula)
        vals[f"B{i}"] = expected
    return inject(save(wb), {"xl/worksheets/sheet2.xml": vals})


def main():
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    (out / "whatif.xlsx").write_bytes(whatif())
    (out / "functions.xlsx").write_bytes(functions())
    print("wrote", out / "whatif.xlsx", out / "functions.xlsx")


if __name__ == "__main__":
    main()
