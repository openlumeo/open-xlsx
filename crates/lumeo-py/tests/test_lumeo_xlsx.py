import importlib
import re
import shutil
from pathlib import Path

import pytest

# The package name is defined once, in pyproject.toml (module-name).
PYPROJECT = Path(__file__).resolve().parents[1] / "pyproject.toml"
PACKAGE = re.search(r'module-name\s*=\s*"(\w+)\._native"', PYPROJECT.read_text()).group(1)
lumeo_xlsx = importlib.import_module(PACKAGE)
Refusal = lumeo_xlsx.Refusal

CORPUS = Path(__file__).resolve().parents[3] / "tests" / "corpus"
XLSX = CORPUS / "paper-evals" / "revenue-plan-row-insertion--revenue-plan.xlsx"
DOCX = CORPUS / "paper-evals" / "rich-block-insertion--eval_fixture_03_structured_surfaces.docx"
PPTX = CORPUS / "paper-evals" / "freeze-autofit-with-explicit-sizing--eval_fixture_02_text.pptx"


def needs(fmt):
    """Skip unless this build has the `fmt` engine (single-format builds)."""
    return pytest.mark.skipif(fmt not in lumeo_xlsx.FORMATS, reason=f"built without {fmt}")


def test_formats_and_create_follow_the_build(tmp_path):
    assert set(lumeo_xlsx.FORMATS) <= {"xlsx", "docx", "pptx"} and lumeo_xlsx.FORMATS
    assert lumeo_xlsx.__name__ == PACKAGE
    assert lumeo_xlsx.Document.__module__ == PACKAGE
    if "docx" in lumeo_xlsx.FORMATS:
        doc = lumeo_xlsx.create(tmp_path / "memo.docx")
        assert doc.format == "docx" and doc.verify()["passed"] is True
        assert repr(doc).startswith(f"<{PACKAGE}.Document docx ")
    if not {"xlsx", "docx"} & set(lumeo_xlsx.FORMATS):
        with pytest.raises(Refusal) as e:
            lumeo_xlsx.create(tmp_path / "deck.pptx")
        assert e.value.kind == "unsupported_structure"


@needs("xlsx")
def test_open_outline_and_revision():
    doc = lumeo_xlsx.open(str(XLSX))
    assert doc.format == "xlsx"
    assert doc.revision.endswith("-r0")
    out = doc.outline(budget=500)
    assert isinstance(out, dict)
    assert out["sheets"][0]["name"] == "Revenue Plan"
    assert len(__import__("json").dumps(out, separators=(",", ":"))) / 4 <= 500
    assert "xlsx" in repr(doc)


def test_read_find_explain_return_python_values():
    doc = lumeo_xlsx.open(DOCX)  # PathLike works too
    page = doc.read("word/document.xml", offset=0, limit=50)
    assert page["returned_chars"] == 50
    assert page["next_offset"] == 50
    if "docx" in lumeo_xlsx.FORMATS:
        hits = doc.find("review meeting")
        assert hits["count"] >= 1
        assert hits["matches"][0]["at"].startswith("body/p")
    x = doc.explain("word/document.xml")
    assert x["relationships_in"][0]["type"] == "officeDocument"
    deck = lumeo_xlsx.open(PPTX)
    hits = deck.find("MERIDIAN")
    if "pptx" in lumeo_xlsx.FORMATS:
        # the deck's engine answers with slide addresses
        assert hits["count"] >= 1
        assert hits["matches"][0]["at"].startswith("s1/shape:")
    else:
        # a format without an engine searches its package parts
        assert hits["total"] >= 1
        assert hits["matches"][0]["part"].startswith("ppt/")

    if "xlsx" in lumeo_xlsx.FORMATS:
        xl = lumeo_xlsx.open(XLSX)
        assert xl.find("SUM(", in_="formulas")["count"] == 2
        assert xl.find("SUM(", **{"in": "values"})["count"] == 0


@needs("xlsx")
def test_refusals_raise_structured_exception():
    doc = lumeo_xlsx.open(XLSX)
    rev = doc.revision
    ops = [{"op": "set_value", "target": "Sheet1!B5", "value": 5}]
    with pytest.raises(Refusal) as e:
        doc.plan(ops)
    assert e.value.kind == "invalid_op"
    assert e.value.where_ == "ops[0]"
    assert "Supported:" in e.value.why
    assert e.value.retryable is False
    d = e.value.to_dict()
    assert d["kind"] == "invalid_op" and d["where"] == "ops[0]"

    with pytest.raises(Refusal) as e:
        doc.commit(ops, expect="stale-r9")
    assert e.value.kind == "stale_target"
    assert e.value.options[0]["call"]["tool"] == "outline"
    assert doc.revision == rev

    with pytest.raises(Refusal) as e:
        doc.read("Sheet1!A1")
    assert e.value.kind == "target_not_found"
    assert e.value.options, "a missing sheet should suggest the real ones"

    with pytest.raises(Refusal) as e:
        doc.undo()
    assert e.value.kind == "nothing_to_undo"

    with pytest.raises(Refusal) as e:
        lumeo_xlsx.open(CORPUS / "hostile" / "not_a_zip.zip")
    assert e.value.kind == "not_a_zip"
    assert isinstance(e.value, Exception)


@needs("pptx")
def test_verify_schema_and_save_copy(tmp_path):
    src = tmp_path / "deck.pptx"
    shutil.copy(PPTX, src)
    doc = lumeo_xlsx.open(src)
    report = doc.verify()
    assert report["passed"] is True
    assert doc.op_schema()["editable"] is True
    receipt = doc.commit([], expect=doc.revision)
    assert receipt["dry_run"] is False
    assert doc.revision.endswith("-r1")
    assert doc.undo().endswith("-r0")
    out = tmp_path / "copy.pptx"
    saved = doc.save(out)
    assert saved["saved"] == str(out)
    assert out.read_bytes() == PPTX.read_bytes()
    # Overwriting the original after someone else changed it is refused.
    src.write_bytes(b"changed by someone else")
    with pytest.raises(Refusal) as e:
        doc.save()
    assert e.value.kind == "file_changed_on_disk"
    assert any("call" in o for o in e.value.options)


@needs("xlsx")
def test_edit_recalculates_dependents_for_readers_without_excel(tmp_path):
    openpyxl = pytest.importorskip("openpyxl")
    doc = lumeo_xlsx.open(XLSX)
    receipt = doc.commit(
        [{"id": "u1", "op": "set", "target": "'Revenue Plan'!B5", "value": 1100}],
        expect=doc.revision,
    )
    changed = {i["location"]: (i.get("before"), i.get("after")) for i in receipt["items"]}
    assert changed["'Revenue Plan'!D7"] == (20500, 21500)
    assert doc.verify()["passed"] is True
    out = tmp_path / "plan.xlsx"
    doc.save(out)
    # A reader that never recalculates (openpyxl data_only) sees real numbers.
    ws = openpyxl.load_workbook(out, data_only=True)["Revenue Plan"]
    assert (ws["D5"].value, ws["D7"].value) == (11000, 21500)
    # Retrying the same op id is a no-op.
    again = doc.commit([{"id": "u1", "op": "set", "target": "'Revenue Plan'!B5", "value": 1100}])
    assert again["skipped_duplicate_ops"] == ["u1"]


@needs("xlsx")
def test_create_new_workbook_and_author_it(tmp_path):
    out = tmp_path / "new.xlsx"
    doc = lumeo_xlsx.create(out, sheets=["Summary"])
    assert out.exists() and doc.format == "xlsx" and doc.path == str(out)
    assert doc.outline()["sheets"][0]["name"] == "Summary"
    doc.commit(
        [
            {"op": "set_range", "target": "Summary!A1:C2", "values": [["Revenue", "Margin", "Profit"], [1000, 0.25, None]]},
            {"op": "set_formula", "target": "Summary!C2", "formula": "=A2*B2"},
            {"op": "set_font", "target": "Summary!A1:C1", "bold": True},
            {"op": "set_number_format", "target": "Summary!B2", "format": "percent"},
            {"op": "set_number_format", "target": "Summary!A2", "format": "currency0"},
            {"op": "add_data_validation", "target": "Summary!D2", "type": "list", "values": ["Base", "Upside"]},
            {"op": "add_chart", "sheet": "Summary", "anchor": "F2", "type": "column", "title": "Revenue",
             "series": [{"values": "Summary!A2:A2"}]},
        ],
        expect=doc.revision,
    )
    assert doc.verify()["passed"] is True
    doc.save()
    with pytest.raises(Refusal) as e:
        lumeo_xlsx.create(out)
    assert e.value.kind == "invalid_op"
    assert any(o.get("call", {}).get("tool") == "open" for o in e.value.options)
    openpyxl = pytest.importorskip("openpyxl")
    wb = openpyxl.load_workbook(out)
    ws = wb["Summary"]
    assert ws["A1"].font.b and ws["B2"].number_format == "0%" and ws["A2"].number_format == '"$"#,##0'
    assert ws["C2"].value == "=A2*B2"
    assert openpyxl.load_workbook(out, data_only=True)["Summary"]["C2"].value == 250
    assert len(ws._charts) == 1
    # overwrite gives a fresh, empty workbook
    fresh = lumeo_xlsx.create(out, sheets=["A", "B"], overwrite=True)
    assert [s["name"] for s in fresh.outline()["sheets"]] == ["A", "B"]


@needs("docx")
def test_edit_a_word_document_and_save_a_copy(tmp_path):
    doc = lumeo_xlsx.open(DOCX)
    assert doc.op_schema()["editable"] is True
    receipt = doc.commit(
        [{"op": "replace_text", "target": {"text": "review meeting"}, "all": True, "with": "review call"}],
        expect=doc.revision,
    )
    assert receipt["items"] and doc.verify()["passed"] is True
    out = tmp_path / "copy.docx"
    doc.save(out)
    again = lumeo_xlsx.open(out)
    assert again.find("review call")["count"] >= 1
    assert again.find("review meeting").get("count", 0) == 0
