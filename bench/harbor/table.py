"""Paper vs Lumeo table from Harbor jobs (stdlib only, no network).

Run: python3 -I table.py JOB_PREFIX      e.g.  python3 -I table.py test-glm
Jobs whose name contains "-paper-" count as Paper's setup and "-lumeo-" as Lumeo's.
Prints Markdown: one row per task, then totals. Tokens are input + output as OpenCode
reports them (input includes cached tokens); cost is what OpenRouter reported to OpenCode.
A trial that never reached the grader (for example an OpenCode setup timeout) is shown
as "error" and left out of the pass rate.
"""
from __future__ import annotations

import json
import sys
from pathlib import Path

JOBS = Path(__file__).resolve().parent / "jobs"


def trials(prefix: str):
    for job in sorted(JOBS.glob(prefix + "*")):
        setup = "paper" if "-paper-" in job.name else "lumeo" if "-lumeo-" in job.name else None
        if not setup:
            continue
        for rp in sorted(job.glob("*/result.json")):
            r = json.loads(rp.read_text())
            ar = r.get("agent_result") or {}
            rewards = (r.get("verifier_result") or {}).get("rewards") or {}
            yield setup, (r.get("task_name") or "").split("/")[-1], {
                "valid": bool(r.get("reward_valid")),
                "reward": rewards.get("reward"),
                "tokens": (ar.get("n_input_tokens") or 0) + (ar.get("n_output_tokens") or 0),
                "cost": ar.get("cost_usd") or 0.0,
                "error": (r.get("exception_info") or {}).get("exception_type"),
            }


def cell(t):
    if t is None:
        return "-", "-", "-"
    if not t["valid"]:
        return "error", "-", "-"
    return ("pass" if t["reward"] == 1.0 else "fail"), f"{t['tokens']:,}", f"${t['cost']:.4f}"


def main() -> int:
    prefix = sys.argv[1] if len(sys.argv) > 1 else "test-glm"
    by = {}
    for setup, task, t in trials(prefix):
        by.setdefault(task, {})[setup] = t
    if not by:
        print(f"no jobs matching {prefix}* in {JOBS}")
        return 1
    print(f"| Task | Paper | Paper tokens | Paper cost | Lumeo | Lumeo tokens | Lumeo cost |")
    print("|---|---|---:|---:|---|---:|---:|")
    for task in sorted(by):
        p, l = cell(by[task].get("paper")), cell(by[task].get("lumeo"))
        print(f"| {task} | {p[0]} | {p[1]} | {p[2]} | {l[0]} | {l[1]} | {l[2]} |")
    print()
    print("| Setup | Passed | Errors (not graded) | Mean tokens per graded trial | Total cost |")
    print("|---|---:|---:|---:|---:|")
    for setup, label in (("paper", "Paper"), ("lumeo", "Lumeo")):
        ts = [v[setup] for v in by.values() if setup in v]
        graded = [t for t in ts if t["valid"]]
        passed = sum(1 for t in graded if t["reward"] == 1.0)
        mean = sum(t["tokens"] for t in graded) / len(graded) if graded else 0
        print(f"| {label} | {passed} of {len(graded)} | {len(ts) - len(graded)} | {mean:,.0f} | ${sum(t['cost'] for t in ts):.4f} |")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
