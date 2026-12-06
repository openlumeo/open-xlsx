"""Measurement 4: speed and peak memory on a large workbook (20 sheets x 5,000 rows).

Each operation = one process: open the file, make the edit, save to a new path.
  paper   venvs/paper python -I paper_perf.py (paper-xlsx 0.2.2, preserve mode)
  lumeo   target/release/lumeo-office apply (commit + IronCalc refill + verify + save)
  lumeo-nv  same with --no-verify (verify skipped; recalculation still runs)
5 runs each, median wall time and median peak RSS from /usr/bin/time -l.
After the runs, one output per library is checked with the IronCalc oracle:
formula cells with no cached value, and cached values that disagree with a
full recalculation.

Usage: python -I perf.py [RUNS]
"""

from __future__ import annotations

import json
import re
import shutil
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # -I drops the script dir
from common import CERTIFY, HERE, LUMEO_RELEASE, OPENPYXL_PY, PAPER_PY, RESULTS, WORK, integrity, run, write_json  # noqa: E402

OPS = {
    "set": [{"op": "set", "target": "S05!B100", "value": 999}],
    "insert10": [{"op": "insert_rows", "sheet": "S10", "before": 2, "count": 10}],
    "rename": [{"op": "rename_sheet", "sheet": "S10", "to": "Renamed Sheet"}],
}


def timed(cmd):
    p = run(["/usr/bin/time", "-l", *cmd], timeout=1800)
    rss = re.search(r"(\d+)\s+maximum resident set size", p.stderr)
    wall = re.search(r"([\d.]+) real", p.stderr)
    return p, (int(rss.group(1)) if rss else None), (float(wall.group(1)) if wall else None)


def certify(path: Path) -> dict:
    p = run([CERTIFY, path], timeout=1800)
    try:
        r = json.loads(p.stdout)["report"]
    except Exception:
        return {"error": p.stdout[-300:] + p.stderr[-300:]}
    return {"formula_cells": r["formula_cells"], "matched": r["matched"],
            "diverged": len(r["diverged"]), "no_cached_value": len(r["no_cached_value"])}


def main(argv) -> int:
    runs = int(argv[0]) if argv else 5
    d = WORK / "perf"
    d.mkdir(parents=True, exist_ok=True)
    src = d / "large.xlsx"
    p = run([OPENPYXL_PY, "-I", HERE / "make_large.py", src])
    assert p.returncode == 0, p.stderr
    results = {"input": {"bytes": src.stat().st_size, "certify": certify(src)}, "runs": runs, "ops": {}}
    for op, ops in OPS.items():
        ops_file = d / f"{op}.ops.json"
        ops_file.write_text(json.dumps(ops))
        row = {}
        variants = {
            "paper": lambda out: [PAPER_PY, "-I", HERE / "paper_perf.py", op, src, out],
            "lumeo": lambda out: [LUMEO_RELEASE, "apply", src, "--ops", ops_file, "--out", out],
            "lumeo-nv": lambda out: [LUMEO_RELEASE, "apply", src, "--ops", ops_file, "--out", out, "--no-verify"],
        }
        for name, cmd in variants.items():
            walls, rsss, status = [], [], []
            out = d / f"{op}.{name}.xlsx"
            for i in range(runs):
                if out.exists():
                    out.unlink()
                p, rss, wall = timed(cmd(out))
                status.append(p.returncode)
                walls.append(wall)
                rsss.append(rss)
            entry = {"exit_codes": status, "wall_s": walls, "peak_rss_bytes": rsss,
                     "median_wall_s": statistics.median(walls), "median_peak_rss_mb": round(statistics.median(rsss) / 2**20, 1)}
            if status[-1] != 0:
                entry["last_stdout"] = p.stdout[-600:]
                entry["last_stderr"] = p.stderr[-600:]
            if out.exists():
                entry["integrity"] = {k: v for k, v in integrity(src, out).items() if k not in ("changed",)}
                entry["certify_output"] = certify(out)
                if name != "paper":
                    out.unlink()
            row[name] = entry
            print(f"{op:9s} {name:9s} median {entry['median_wall_s']:.3f}s  rss {entry['median_peak_rss_mb']} MB  exits {status}")
        results["ops"][op] = row
    write_json(RESULTS / "perf.json", results)
    shutil.rmtree(d)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
