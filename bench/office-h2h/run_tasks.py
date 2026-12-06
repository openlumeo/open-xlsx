"""Measurement 1 (+5): Paper's own xlsx task graders against three solutions.

For each task in paper-office-evals/paper-xlsx/02-paper-instruments/tasks:
  reference  Paper's shipped solution/ (solve.sh copies a prebuilt output file)
  paper      tasks/<id>/paper.py run with paper-xlsx 0.2.2 (written for this bench)
  lumeo      tasks/<id>/lumeo.json: JSON ops applied with the Lumeo CLI only

Every solution is graded by the task's unmodified tests/grader.py, called the
way tests/secure_runner.py calls it (`grader.py ROOT REWARD GRADING`), with the
container paths /app -> a temp ROOT and /logs/verifier -> a temp dir. The
grader and its golden file are copied, never edited.

Usage: python -I run_tasks.py [task-id ...]
"""

from __future__ import annotations

import ast
import json
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # -I drops the script dir
from common import (
    OPENPYXL_PY,
    PAPER_PY,
    RESULTS,
    TASKS_SRC,
    WORK,
    HERE,
    integrity,
    lumeo_bin,
    run,
    sha256,
    write_json,
)


def task_config(task_dir: Path) -> dict:
    src = (task_dir / "tests" / "grader.py").read_text()
    i = src.index("TASK = ")
    j = src.index("\nimport hashlib", i)
    return ast.literal_eval(src[i + len("TASK = ") : j].strip())


def fresh_root(task_dir: Path, cfg: dict, variant: str) -> tuple[Path, Path]:
    base = WORK / "tasks" / cfg["id"] / variant
    if base.exists():
        shutil.rmtree(base)
    root = base / "app"
    fixtures = root / "eval_fixtures" / "xlsx"
    fixtures.mkdir(parents=True)
    (root / "evals").mkdir()
    fs = task_dir / "environment" / "filesystem"
    if fs.is_dir():
        for f in fs.iterdir():
            shutil.copy2(f, fixtures / f.name)
    tests = base / "tests"
    shutil.copytree(task_dir / "tests", tests)
    return root, tests


def grade(root: Path, tests: Path) -> dict:
    logs = root.parent / "logs" / "verifier"
    logs.mkdir(parents=True, exist_ok=True)
    p = run(
        [
            OPENPYXL_PY,
            "-I",
            tests / "grader.py",
            root,
            logs / "reward.txt",
            logs / "grading.json",
        ]
    )
    if p.returncode != 0:
        return {"reward": 0.0, "hard_failures": [f"grader exit {p.returncode}: {p.stderr[-800:]}"], "checks": []}
    return json.loads((logs / "grading.json").read_text())


def solve_reference(task_dir: Path, cfg: dict, root: Path) -> dict:
    out = root / cfg["output"]
    out.parent.mkdir(parents=True, exist_ok=True)
    sol = task_dir / "solution"
    files = [f for f in sol.iterdir() if f.name != "solve.sh"]
    assert len(files) == 1, files
    shutil.copy2(files[0], out)
    return {"status": "ran"}


def solve_paper(task_dir: Path, cfg: dict, root: Path) -> dict:
    script = HERE / "tasks" / cfg["id"] / "paper.py"
    if not script.exists():
        return {"status": "no_script"}
    out = root / cfg["output"]
    out.parent.mkdir(parents=True, exist_ok=True)
    inp = root / cfg["inputs"][0]["path"] if cfg.get("inputs") else ""
    p = run([PAPER_PY, "-I", script, inp, out, root / "eval_fixtures" / "xlsx"], cwd=root)
    res = {"status": "ran" if p.returncode == 0 else "error", "exit": p.returncode,
           "stdout": p.stdout[-1500:], "stderr": p.stderr[-1500:]}
    if (HERE / "tasks" / cfg["id"] / "paper.unsupported").exists():
        res["note"] = (HERE / "tasks" / cfg["id"] / "paper.unsupported").read_text().strip()
    return res


def solve_lumeo(task_dir: Path, cfg: dict, root: Path) -> dict:
    spec_path = HERE / "tasks" / cfg["id"] / "lumeo.json"
    if not spec_path.exists():
        return {"status": "no_spec"}
    spec = json.loads(spec_path.read_text())
    if "unsupported" in spec:
        return {"status": "unsupported", "why": spec["unsupported"]}
    out = root / cfg["output"]
    out.parent.mkdir(parents=True, exist_ok=True)
    if "create" in spec:
        # Creation task (no input file): `lumeo-office new OUT --sheet ...
        # --ops ops.json` builds the workbook, applies the ops, verifies and
        # saves, with the CLI's default verify.
        ops_file = root.parent / "ops.json"
        ops_file.write_text(json.dumps(spec["ops"]))
        cmd = [lumeo_bin(), "new", out]
        for sheet in spec["create"].get("sheets", []):
            cmd += ["--sheet", sheet]
        p = run(cmd + ["--ops", ops_file])
        res = {"status": "ran" if p.returncode == 0 else "refused" if p.returncode == 2 else "error",
               "exit": p.returncode}
        try:
            res["cli"] = json.loads(p.stdout)
        except json.JSONDecodeError:
            res["stdout"] = p.stdout[-1500:]
        res["stderr"] = p.stderr[-800:]
        return res
    inp = root / cfg["inputs"][0]["path"]
    if "report" in spec:
        # Inspection task: run one read-only CLI query and map its JSON fields
        # 1:1 into the requested report shape (no other logic).
        # `lumeo-office verify --full` lists error cells as "Sheet!A1: #CODE" in
        # the locations of one named check; split each string into the fields.
        # (--full: the complete list of checks; the default output only shows
        # the checks that fail or warn.)
        r = spec["report"]
        p = run([lumeo_bin(), "verify", inp, "--full"])
        if p.returncode not in (0, 2):
            return {"status": "error", "exit": p.returncode, "stdout": p.stdout[-1500:]}
        data = json.loads(p.stdout)
        items = []
        for check in data["checks"]:
            if check["name"] != r["check"]:
                continue
            for loc in check.get("locations", []):
                where, code = loc.split(": ", 1)
                sheet, cell = where.rsplit("!", 1)
                if sheet.startswith("'") and sheet.endswith("'"):
                    sheet = sheet[1:-1].replace("''", "'")
                items.append({"sheet": sheet, "cell": cell, "error": code})
        out.write_text(json.dumps({"errors": items}, indent=2) + "\n")
        return {"status": "ran", "exit": p.returncode, "cli": p.stdout[-1500:]}
    ops_file = root.parent / "ops.json"
    ops_file.write_text(json.dumps(spec["ops"]))
    p = run([lumeo_bin(), "apply", inp, "--ops", ops_file, "--out", out])
    res = {"status": "ran" if p.returncode == 0 else "refused" if p.returncode == 2 else "error",
           "exit": p.returncode}
    try:
        res["cli"] = json.loads(p.stdout)
    except json.JSONDecodeError:
        res["stdout"] = p.stdout[-1500:]
    res["stderr"] = p.stderr[-800:]
    return res


SOLVERS = {"reference": solve_reference, "paper": solve_paper, "lumeo": solve_lumeo}


def summarize(g: dict) -> dict:
    failed = [c for c in g.get("checks", []) if not c.get("passed")]
    return {
        "reward": g.get("reward"),
        "checks": len(g.get("checks", [])),
        "checks_failed": len(failed),
        "failed": [{"name": c.get("name"), "detail": str(c.get("detail", ""))[:400]} for c in failed][:12],
        "hard_failures": [h[:400] for h in g.get("hard_failures", [])][:8],
    }


def main(argv: list[str]) -> int:
    ids = argv or sorted(p.name for p in TASKS_SRC.iterdir() if p.is_dir())
    all_results = {}
    out_file = RESULTS / "tasks.json"
    if argv and out_file.exists():
        all_results = json.loads(out_file.read_text())
    for tid in ids:
        task_dir = TASKS_SRC / tid
        cfg = task_config(task_dir)
        row = {}
        for variant, solver in SOLVERS.items():
            root, tests = fresh_root(task_dir, cfg, variant)
            solved = solver(task_dir, cfg, root)
            entry = {"solve": solved}
            if solved["status"] in ("ran", "refused", "error") or variant == "reference":
                out = root / cfg["output"]
                g = grade(root, tests)
                entry["grade"] = summarize(g)
                (root.parent / "grading.full.json").write_text(json.dumps(g, indent=2))
                inputs = cfg.get("inputs") or []
                if out.exists() and out.suffix in (".xlsx", ".xlsm") and inputs:
                    entry["integrity"] = integrity(root / inputs[0]["path"], out)
                    entry["output_sha256"] = sha256(out)
                # input must be untouched by the solver
                for item in inputs:
                    if sha256(root / item["path"]) != item["sha256"]:
                        entry["input_modified"] = True
            row[variant] = entry
            g = entry.get("grade", {})
            print(f"{tid:42s} {variant:9s} {solved['status']:12s} reward={g.get('reward')}  failed={g.get('checks_failed')}/{g.get('checks')}")
        all_results[tid] = row
    write_json(out_file, all_results)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
