"""Summarize Harbor jobs in bench/harbor/jobs (stdlib only, no network).

Run: python3 -I summarize.py [JOB_NAME_PREFIX]   (default prefix: pilot-)

Per trial: reward, tokens (input / cached / output), cost, agent wall time, steps, and
what the agent actually did, read from OpenCode's raw event stream (agent/opencode.txt)
and Harbor's ATIF trajectory (agent/trajectory.json):
  skill   the agent loaded a skill through OpenCode's skill tool (and which)
  lumeo   commands that ran the lumeo-office CLI or imported lumeo_office
  paper   Python that called API only paper-xlsx has (same short list as bench/agent-ab)
  raw     commands that unzip / zipfile / parse the package XML directly
"""
from __future__ import annotations

import json
import re
import sys
from datetime import datetime
from pathlib import Path

JOBS = Path(__file__).resolve().parent / "jobs"
PAPER_ONLY = re.compile(r"copy_format\(|diff_workbooks\(|scan_errors\(|oracle\.(recalc|certify|evaluate)|"
                        r"receipt=True|\.replace_image\(|\.repoint\(|set_pivot_refresh_on_load\(|"
                        r"openpyxl\.preserve|PaperRefusal|append_table_row\(|allowed_values\(")
RAW = re.compile(r"\bunzip\b|zipfile|ElementTree|lxml\.etree|xml\.dom")


def seconds(a, b):
    try:
        return (datetime.fromisoformat(b.replace("Z", "+00:00")) - datetime.fromisoformat(a.replace("Z", "+00:00"))).total_seconds()
    except Exception:
        return None


def tool_calls(trial: Path):
    """[(tool_name, input_text)] from OpenCode's raw JSON event lines."""
    out = []
    raw = trial / "agent" / "opencode.txt"
    if not raw.exists():
        return out
    for line in raw.read_text(errors="replace").splitlines():
        try:
            ev = json.loads(line)
        except Exception:
            continue
        part = ev.get("part") or {}
        if part.get("type") == "tool":
            state = part.get("state") or {}
            inp = state.get("input") or {}
            out.append((part.get("tool") or "?", json.dumps(inp)))
    return out


def summarize(trial: Path) -> dict:
    r = json.loads((trial / "result.json").read_text())
    ar = r.get("agent_result") or {}
    vr = r.get("verifier_result") or {}
    rewards = vr.get("rewards") or {}
    calls = tool_calls(trial)
    skills = sorted({re.sub(r'.*"name": ?"([^"]+)".*', r"\1", i) for t, i in calls if t == "skill"})
    text = "\n".join(i for _, i in calls)
    ex = (r.get("exception_info") or {}).get("exception_type")
    return {
        "task": (r.get("task_name") or "").split("/")[-1],
        "reward": rewards.get("reward", next(iter(rewards.values()), None) if rewards else None),
        "in": ar.get("n_input_tokens"), "cached": ar.get("n_cache_tokens"), "out": ar.get("n_output_tokens"),
        "cost": ar.get("cost_usd"),
        "wall": seconds((r.get("agent_execution") or {}).get("started_at") or "", (r.get("agent_execution") or {}).get("finished_at") or ""),
        "calls": len(calls),
        "skill": ",".join(skills) or "-",
        "lumeo": len(re.findall(r"lumeo-office |lumeo_office", text)),
        "paper": len(PAPER_ONLY.findall(text)),
        "raw": len(RAW.findall(text)),
        "error": ex,
    }


def main() -> int:
    prefix = sys.argv[1] if len(sys.argv) > 1 else "pilot-"
    jobs = sorted(p for p in JOBS.iterdir() if p.is_dir() and p.name.startswith(prefix)) if JOBS.exists() else []
    if not jobs:
        print(f"no jobs starting with {prefix!r} in {JOBS}")
        return 1
    tot = 0.0
    for job in jobs:
        trials = sorted(p for p in job.iterdir() if (p / "result.json").exists() and p.is_dir())
        print(f"\n== {job.name}  ({len(trials)} trials)")
        print(f"   {'task':38s} {'reward':>6} {'in':>9} {'cached':>9} {'out':>7} {'cost':>8} {'wall s':>7} {'calls':>5}  skill loaded        lumeo paper raw  error")
        for t in trials:
            s = summarize(t)
            tot += s["cost"] or 0
            f = lambda v, w, fmt="{:,}": (fmt.format(v) if v is not None else "-").rjust(w)
            print(f"   {s['task']:38s} {f(s['reward'], 6, '{}')} {f(s['in'], 9)} {f(s['cached'], 9)} {f(s['out'], 7)} "
                  f"{f(s['cost'], 8, '${:.4f}')} {f(s['wall'], 7, '{:.0f}')} {s['calls']:>5}  {s['skill'][:18]:18s} "
                  f"{s['lumeo']:>5} {s['paper']:>5} {s['raw']:>3}  {s['error'] or ''}")
    print(f"\ntotal reported cost: ${tot:.4f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
