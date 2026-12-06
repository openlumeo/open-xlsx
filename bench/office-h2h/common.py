"""Shared paths and helpers for the Lumeo vs paper-xlsx head-to-head.

Standard library only. Run every script with `python -I` (see run_all.sh).
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
EVALS = Path(
    os.environ.get(
        "PAPER_EVALS", str(Path(__file__).resolve().parents[2].parent / "paper-office-evals")
    )
)
TASKS_SRC = EVALS / "paper-xlsx" / "02-paper-instruments" / "tasks"
CORPUS = REPO / "tests" / "corpus" / "paper-evals"
HOSTILE = REPO / "tests" / "corpus" / "hostile"
WORK = HERE / "work"  # gitignored scratch
RESULTS = HERE / "results"

# Interpreters made by setup.sh; PAPER_XLSX_PY / OPENPYXL_PY name others.
PAPER_PY = Path(os.environ.get("PAPER_XLSX_PY", str(HERE / "venvs" / "paper" / "bin" / "python")))
OPENPYXL_PY = Path(os.environ.get("OPENPYXL_PY", str(HERE / "venvs" / "openpyxl" / "bin" / "python")))
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", str(REPO / "target")))  # as cargo builds
LUMEO_DEBUG = TARGET / "debug" / "lumeo-xlsx"
LUMEO_RELEASE = TARGET / "release" / "lumeo-xlsx"
CERTIFY = TARGET / "release" / "examples" / "certify"


def lumeo_bin() -> Path:
    return LUMEO_RELEASE if LUMEO_RELEASE.exists() else LUMEO_DEBUG


def sha256(path: Path) -> str:
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def run(cmd, **kw) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(c) for c in cmd], capture_output=True, text=True, **kw
    )


def zip_parts(path: Path) -> dict[str, bytes]:
    with zipfile.ZipFile(path) as z:
        return {i.filename: z.read(i) for i in z.infolist()}


def changed_bytes(x: bytes, y: bytes) -> int:
    """Bytes in the changed regions of two XML parts.

    Strip the common prefix and suffix, split the middle into XML units (sheet
    rows when the part has <row> elements, else tags/text), diff the units and
    sum, per non-equal block, the larger side's length. Falls back to the
    prefix/suffix span when the middle has more than 60,000 units.
    """
    import difflib
    import re

    if x == y:
        return 0
    p, n = 0, min(len(x), len(y))
    while p < n and x[p] == y[p]:
        p += 1
    s = 0
    while s < n - p and x[len(x) - 1 - s] == y[len(y) - 1 - s]:
        s += 1
    mx, my = x[p : len(x) - s], y[p : len(y) - s]
    pat = rb"(?=<row )" if (b"<row " in mx or b"<row " in my) else rb"(?<=>)"
    ta, tb = re.split(pat, mx), re.split(pat, my)
    if max(len(ta), len(tb)) > 60_000:
        return max(len(mx), len(my))
    total = 0
    for op, i1, i2, j1, j2 in difflib.SequenceMatcher(None, ta, tb, autojunk=False).get_opcodes():
        if op != "equal":
            total += max(sum(map(len, ta[i1:i2])), sum(map(len, tb[j1:j2])))
    return total


def integrity(before: Path, after: Path) -> dict:
    """Part-level diff of two packages (uncompressed bytes).

    parts_changed: parts whose bytes differ, plus added and removed parts.
    bytes_changed: sum of changed_bytes() over changed parts (uncompressed XML);
    added/removed parts count their full size. Also file-level byte sizes.
    """
    a = zip_parts(before)
    b = zip_parts(after)
    changed, added, removed = [], [], []
    delta = 0
    for name in sorted(set(a) | set(b)):
        x, y = a.get(name), b.get(name)
        if x is None:
            added.append(name)
            delta += len(y)
        elif y is None:
            removed.append(name)
            delta += len(x)
        elif x != y:
            changed.append(name)
            delta += changed_bytes(x, y)
    return {
        "parts_total_in": len(a),
        "parts_changed": len(changed) + len(added) + len(removed),
        "changed": changed,
        "added": added,
        "removed": removed,
        "bytes_changed": delta,
        "bytes_total_in": sum(map(len, a.values())),
        "file_bytes_in": Path(before).stat().st_size,
        "file_bytes_out": Path(after).stat().st_size,
    }


def write_json(path: Path, data) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, sort_keys=True, default=str) + "\n")
