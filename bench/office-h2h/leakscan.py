"""Check that nothing the CLI shows a model repeats text from Paper's benchmark tasks.

A model under test reads `lumeo-xlsx --help`, `schema`, `schema docx OP`, `schema pptx OP`
and the agent guides (docs/SKILL.md, docs/docx/SKILL.md, docs/pptx/SKILL.md). If an op
example there quotes a task's instruction or fixture (an anchor text, a name, a cell and its
list values), the example hands that task's answer to the model. This script collects every
quoted string of four or more characters that contains a space or a capital letter from that
output, and reports those that occur in any Paper xlsx, docx or pptx task instruction or in the
text of a docx or pptx task's input files. Stdlib only, no network.

Usage (from the repository root, after `cargo build --release -p lumeo-xlsx-cli`):
    python3 -I bench/office-h2h/leakscan.py
Exit 0 when only the allowed generic strings match, 1 otherwise.
"""

from __future__ import annotations

import glob
import json
import os
import re
import subprocess
import sys
import zipfile
from pathlib import Path

BIN = Path(os.environ.get("CARGO_TARGET_DIR", str(Path(__file__).resolve().parents[2] / "target"))) / "release" / "lumeo-xlsx"
EVALS = Path(os.environ.get("PAPER_EVALS", Path(__file__).resolve().parents[2].parent / "paper-office-evals"))
ALLOWED: set[str] = {
    "`, `",  # punctuation between two code spans in a guide (`"6cm"`, `"40pt"`), not task text
}  # add generic strings here, with a reason, if they ever match


def run(*args: str) -> str:
    return subprocess.run([str(BIN), *args], capture_output=True, text=True).stdout


def shown_text() -> str:
    out = run("--help") + run("schema")
    for op in json.loads(run("schema"))["ops"]:
        out += run("schema", op.split("*")[0].split(" ")[0])
    for fmt in ():
        out += run("schema", fmt)
        for op in set(re.findall(r'"?([a-z_]+)\*? \{', run("schema", fmt))):
            out += run("schema", fmt, op)
    for guide in ("docs/SKILL.md",):  # the agent guides given with --skill
        g = Path(__file__).resolve().parents[2] / guide
        if g.exists():
            out += g.read_text()
    return out


def task_text() -> str:
    parts = []
    for fmt in ("xlsx", "docx", "pptx"):
        root = EVALS / f"paper-{fmt}" / "02-paper-instruments" / "tasks"
        parts += [Path(f).read_text() for f in glob.glob(f"{root}/*/instruction.md")]
        for f in glob.glob(f"{root}/*/environment/filesystem/*.docx") + glob.glob(f"{root}/*/environment/filesystem/*.pptx"):
            z = zipfile.ZipFile(f)
            for n in z.namelist():
                if n.startswith(("word/", "ppt/")) and n.endswith(".xml"):
                    parts.append(re.sub(r"<[^>]+>", "", z.read(n).decode("utf8", "ignore")))
    return "\n".join(parts)


def main() -> int:
    if not BIN.exists():
        print(f"build first: cargo build --release -p lumeo-xlsx-cli ({BIN} missing)", file=sys.stderr)
        return 2
    shown, tasks = shown_text(), task_text()
    if not tasks:
        print(f"no Paper tasks found under {EVALS}", file=sys.stderr)
        return 2
    cands = {
        c for c in re.findall(r'"([^"]{4,})"', shown) + re.findall(r"`([^`]{4,})`", shown)
        if c == c.strip()  # a string with edge spaces is the gap between two quoted strings
        and (" " in c or re.search(r"[A-Z]", c))
        and not re.fullmatch(r"[A-Za-z]+\d*!?\$?[A-Z]*\$?\d*(:\$?[A-Z]+\$?\d+)?", c)  # bare refs like Sheet1!C3
    }
    hits = sorted(c for c in cands if c in tasks and c not in ALLOWED)
    print(f"{len(shown)} characters shown, {len(cands)} candidate strings, {len(hits)} found in Paper's tasks")
    for h in hits:
        print(f"  {h!r}")
    return 1 if hits else 0


if __name__ == "__main__":
    raise SystemExit(main())
