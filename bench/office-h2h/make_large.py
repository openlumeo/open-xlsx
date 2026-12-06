"""Generate the large workbook for measurement 4 (standard library only).

20 sheets x 5,000 data rows. Per sheet S01..S20, row r (2..5001):
  A id (= r-1)   B units   C price   D =B*C   E ='S<prev>'!D<r>+B<r>  (S01: =D<r>)
Row 5002: =SUM() of B, D and E. Sheet Summary: per sheet the total, a
VLOOKUP into that sheet, and a grand total. Every formula has a correct cached
value, as a file saved by Excel would. Deterministic output.

usage: python -I make_large.py OUT.xlsx [SHEETS] [ROWS]
"""

import sys
import zipfile

out = sys.argv[1]
SHEETS = int(sys.argv[2]) if len(sys.argv) > 2 else 20
ROWS = int(sys.argv[3]) if len(sys.argv) > 3 else 5000
NS = 'xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"'
names = [f"S{i:02d}" for i in range(1, SHEETS + 1)]


def num(v):
    return repr(float(v)) if isinstance(v, float) and not v.is_integer() else str(int(v))


def istr(ref, text):
    return f'<c r="{ref}" t="inlineStr"><is><t>{text}</t></is></c>'


D = {}  # (sheet, row) -> D value
E = {}
sheet_xml = []
for si, name in enumerate(names):
    rows = ['<row r="1">' + "".join(istr(f"{c}1", h) for c, h in zip("ABCDE", ["Id", "Units", "Price", "Revenue", "Running"])) + "</row>"]
    tb = td = te = 0
    for r in range(2, ROWS + 2):
        units = (r * 7 + si * 13) % 97 + 1
        price = ((r * 3 + si) % 50) + 0.5
        d = units * price
        e = (D[(names[si - 1], r)] + units) if si else d
        D[(name, r)] = d
        E[(name, r)] = e
        tb += units
        td += d
        te += e
        ef = f"'{names[si - 1]}'!D{r}+B{r}" if si else f"D{r}"
        rows.append(
            f'<row r="{r}"><c r="A{r}"><v>{r - 1}</v></c><c r="B{r}"><v>{units}</v></c>'
            f'<c r="C{r}"><v>{num(price)}</v></c><c r="D{r}"><f>B{r}*C{r}</f><v>{num(d)}</v></c>'
            f'<c r="E{r}"><f>{ef}</f><v>{num(e)}</v></c></row>'
        )
    t = ROWS + 2
    rows.append(
        f'<row r="{t}">{istr(f"A{t}", "Total")}<c r="B{t}"><f>SUM(B2:B{t - 1})</f><v>{num(tb)}</v></c>'
        f'<c r="D{t}"><f>SUM(D2:D{t - 1})</f><v>{num(td)}</v></c><c r="E{t}"><f>SUM(E2:E{t - 1})</f><v>{num(te)}</v></c></row>'
    )
    sheet_xml.append(
        f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet {NS}><dimension ref="A1:E{t}"/>'
        f"<sheetData>{''.join(rows)}</sheetData></worksheet>"
    )

# Summary sheet
srows = ['<row r="1">' + istr("A1", "Sheet") + istr("B1", "Revenue") + istr("C1", "Lookup id 100") + "</row>"]
grand = 0
for i, name in enumerate(names):
    r = i + 2
    t = ROWS + 2
    tot = sum(D[(name, rr)] for rr in range(2, ROWS + 2))
    grand += tot
    srows.append(
        f'<row r="{r}">{istr(f"A{r}", name)}<c r="B{r}"><f>\'{name}\'!D{t}</f><v>{num(tot)}</v></c>'
        f'<c r="C{r}"><f>VLOOKUP(100,\'{name}\'!$A$2:$D${t - 1},4,FALSE)</f><v>{num(D[(name, 101)])}</v></c></row>'
    )
g = len(names) + 2
srows.append(f'<row r="{g}">{istr(f"A{g}", "Grand total")}<c r="B{g}"><f>SUM(B2:B{g - 1})</f><v>{num(grand)}</v></c></row>')
sheet_xml.append(
    f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet {NS}><dimension ref="A1:C{g}"/>'
    f"<sheetData>{''.join(srows)}</sheetData></worksheet>"
)
all_names = names + ["Summary"]

ct = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
    '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
    '<Default Extension="xml" ContentType="application/xml"/>'
    '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>'
    '<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>'
    + "".join(
        f'<Override PartName="/xl/worksheets/sheet{i + 1}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>'
        for i in range(len(all_names))
    )
    + "</Types>"
)
rels = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
    '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>'
    "</Relationships>"
)
wb = (
    f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook {NS}><sheets>'
    + "".join(f'<sheet name="{n}" sheetId="{i + 1}" r:id="rId{i + 1}"/>' for i, n in enumerate(all_names))
    + '</sheets><calcPr calcId="191029"/></workbook>'
)
wbrels = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
    '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
    + "".join(
        f'<Relationship Id="rId{i + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{i + 1}.xml"/>'
        for i in range(len(all_names))
    )
    + f'<Relationship Id="rId{len(all_names) + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>'
    "</Relationships>"
)
styles = (
    f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet {NS.split(" ")[0]}>'
    '<fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>'
    '<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>'
    '<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>'
    '<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>'
    '<cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>'
    '<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>'
)
FIXED = (2024, 1, 1, 0, 0, 0)
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    def put(name, data):
        z.writestr(zipfile.ZipInfo(name, FIXED), data, compress_type=zipfile.ZIP_DEFLATED)

    put("[Content_Types].xml", ct)
    put("_rels/.rels", rels)
    put("xl/workbook.xml", wb)
    put("xl/_rels/workbook.xml.rels", wbrels)
    put("xl/styles.xml", styles)
    for i, x in enumerate(sheet_xml):
        put(f"xl/worksheets/sheet{i + 1}.xml", x)
print(out)
