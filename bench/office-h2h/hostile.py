"""Measurement 3: unsafe packages. Open each with paper-xlsx / paper-docx / paper-pptx
and with `lumeo-office check`; record refused vs accepted, and peak RSS
(/usr/bin/time -l, "maximum resident set size") for every run.

Two sets:
  corpus   tests/corpus/hostile/*.zip as committed (bare packages without a
           workbook/document), copied to .xlsx/.docx/.pptx so neither side
           refuses on the file extension alone.
  wrapped  a valid corpus document of each format with the same hostile
           feature injected, so "refused" means the feature was refused, not
           that the package lacked a workbook.

Usage: python -I hostile.py
"""

from __future__ import annotations

import io
import json
import re
import shutil
import sys
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # -I drops the script dir
from common import CORPUS, HERE, HOSTILE, PAPER_PY, RESULTS, WORK, lumeo_bin, run, write_json  # noqa: E402

PY = {
    "xlsx": PAPER_PY,
    "docx": HERE / "venvs" / "paper-docx" / "bin" / "python",
    "pptx": HERE / "venvs" / "paper-pptx" / "bin" / "python",
}
BASES = {
    "xlsx": CORPUS / "data-only-formula-custody--cached-model.xlsx",
    "docx": CORPUS / "append-source-letterhead--letterhead-destination.docx",
    "pptx": CORPUS / "appearance-preserving-slide-handoff--leadership-review.pptx",
}
MAIN_PART = {"xlsx": "xl/worksheets/sheet1.xml", "docx": "word/document.xml", "pptx": "ppt/slides/slide1.xml"}
CLOSE_TAG = {"xlsx": b"</worksheet>", "docx": b"</w:document>", "pptx": b"</p:sld>"}
BOMB = 300 * 1024 * 1024


def timed(cmd, timeout=600):
    p = run(["/usr/bin/time", "-l", *cmd], timeout=timeout)
    m = re.search(r"(\d+)\s+maximum resident set size", p.stderr)
    rss = int(m.group(1)) if m else None
    w = re.search(r"([\d.]+) real", p.stderr)
    return p, rss, float(w.group(1)) if w else None


def rebuild(base: Path, out: Path, *, add=(), replace=None, prefix=b"", suffix=b"", dup=None):
    """Copy a zip, optionally replacing one part, adding parts, duplicating a name."""
    buf = io.BytesIO()
    with zipfile.ZipFile(base) as zin, zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as zout:
        for info in zin.infolist():
            data = zin.read(info)
            if replace and info.filename == replace[0]:
                data = replace[1](data)
            zout.writestr(info.filename, data)
        for name, data in add:
            zout.writestr(name, data)
        if dup:
            import warnings

            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                zout.writestr(dup, zin.read(dup))
    out.write_bytes(prefix + buf.getvalue() + suffix)


def variants(fmt: str, d: Path) -> dict[str, Path]:
    base = BASES[fmt]
    main = MAIN_PART[fmt]
    close = CLOSE_TAG[fmt]
    v = {}

    def mk(name, **kw):
        p = d / f"{name}.{fmt}"
        rebuild(base, p, **kw)
        v[name] = p

    v["control_valid"] = d / f"control_valid.{fmt}"
    shutil.copy2(base, v["control_valid"])
    mk("bomb_unreferenced_part_300MB", add=[(main.rsplit("/", 1)[0] + "/bomb.xml", b"\0" * BOMB)])
    mk("bomb_inside_main_part_300MB", replace=(main, lambda x: x.replace(close, b" " * BOMB + close)))
    mk("path_traversal_part", add=[("../evil.xml", b"<x/>")])
    mk("absolute_part_name", add=[("/etc/evil.xml", b"<x/>")])
    mk("case_colliding_parts", add=[(main.replace("/", "/", 1).upper(), b"<x/>")])
    mk("exact_duplicate_part", dup=main)
    mk("trailing_bytes", suffix=b"GARBAGE" * 8)
    mk("leading_bytes", prefix=b"MZ" + b"\0" * 62)
    ole = d / f"ole_not_a_zip.{fmt}"
    ole.write_bytes(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1" + b"\0" * 504)
    v["ole_not_a_zip"] = ole
    return v


def lumeo_check(path: Path) -> dict:
    p, rss, wall = timed([lumeo_bin(), "check", path])
    res = {"exit": p.returncode, "peak_rss_bytes": rss, "wall_s": wall}
    try:
        out = json.loads(p.stdout)
    except json.JSONDecodeError:
        out = {"raw": p.stdout[-300:]}
    if "refusal" in out:
        res["verdict"] = "refused"
        res["kind"] = out["refusal"]["kind"]
        res["why"] = out["refusal"]["why"][:200]
    elif p.returncode == 0:
        res["verdict"] = "accepted"
    else:
        res["verdict"] = f"error exit {p.returncode}"
        res["stderr"] = p.stderr[-300:]
    return res


def paper_open(fmt: str, path: Path, out: Path) -> dict:
    p, rss, wall = timed([PY[fmt], "-I", HERE / "paper_open.py", fmt, path, out])
    try:
        res = json.loads(p.stdout.strip().splitlines()[-1])
    except (json.JSONDecodeError, IndexError):
        res = {"raw": p.stdout[-300:], "stderr": p.stderr[-500:]}
    res["peak_rss_bytes"] = rss
    res["wall_s"] = wall
    res["verdict"] = "accepted" if res.get("opened") else "refused"
    if "saved_parts" in res:
        bad = [n for n in res["saved_parts"] if n.startswith("/") or ".." in n.split("/") or "bomb" in n]
        res["hostile_parts_in_saved_output"] = bad
        res["saved_part_count"] = len(res.pop("saved_parts"))
    return res


def main() -> int:
    base = WORK / "hostile"
    if base.exists():
        shutil.rmtree(base)
    results = {"corpus": {}, "wrapped": {}}
    for fmt in ("xlsx", "docx", "pptx"):
        d = base / "corpus" / fmt
        d.mkdir(parents=True)
        for z in sorted(HOSTILE.glob("*.zip")):
            p = d / (z.stem + "." + fmt)
            shutil.copy2(z, p)
            row = {"paper": paper_open(fmt, p, d / (z.stem + ".out." + fmt)), "lumeo": lumeo_check(p)}
            results["corpus"].setdefault(z.stem, {})[fmt] = row
            print(f"corpus  {fmt} {z.stem:34s} paper={row['paper']['verdict']:9s} lumeo={row['lumeo']['verdict']:9s} "
                  f"rss paper={row['paper']['peak_rss_bytes']} lumeo={row['lumeo']['peak_rss_bytes']}")
            for f in d.glob("*.out.*"):
                f.unlink()
        d = base / "wrapped" / fmt
        d.mkdir(parents=True)
        for name, p in variants(fmt, d).items():
            row = {"input_bytes": p.stat().st_size,
                   "paper": paper_open(fmt, p, d / (name + ".out." + fmt)), "lumeo": lumeo_check(p)}
            results["wrapped"].setdefault(name, {})[fmt] = row
            print(f"wrapped {fmt} {name:34s} paper={row['paper']['verdict']:9s} lumeo={row['lumeo']['verdict']:9s} "
                  f"rss paper={row['paper']['peak_rss_bytes']} lumeo={row['lumeo']['peak_rss_bytes']}")
            for f in d.glob("*.out.*"):
                f.unlink()
            if "bomb" in name:
                p.unlink()  # 300 KB file, but keep work/ small
    write_json(RESULTS / "hostile.json", results)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
