"""Where the tokens go in OpenCode trials (stdlib only, no network).

Run: python3 -I token_breakdown.py JOB_PREFIX [JOB_PREFIX ...] [--calls]

For every trial under jobs/<prefix>*: model steps, tokens (input incl. cache reads, output,
reasoning) and cost summed from OpenCode's step-finish events, tool calls, and the characters
of tool output the model had to read (each tool output is re-read on every later step, so a
big early output costs many times its size). --calls lists every tool call with its output size.
"""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path

JOBS = Path(__file__).resolve().parent / "jobs"


def trial_events(trial: Path):
    for line in (trial / "agent" / "opencode.txt").read_text(errors="replace").splitlines():
        try:
            yield json.loads(line)
        except Exception:
            continue


def breakdown(trial: Path):
    steps, inp, out, rsn, cost = 0, 0, 0, 0, 0.0
    calls = []  # (step index, tool, what, output chars)
    for ev in trial_events(trial):
        part = ev.get("part") or {}
        if part.get("type") == "step-finish":
            t = part.get("tokens") or {}
            steps += 1
            inp += (t.get("input") or 0) + ((t.get("cache") or {}).get("read") or 0)
            out += t.get("output") or 0
            rsn += t.get("reasoning") or 0
            cost += part.get("cost") or 0
        elif part.get("type") == "tool":
            st = part.get("state") or {}
            i = st.get("input") or {}
            what = i.get("command") or i.get("filePath") or i.get("name") or json.dumps(i)
            calls.append((steps, part.get("tool"), re.sub(r"\s+", " ", str(what)), len(str(st.get("output") or ""))))
    # weight: an output produced before step k is re-read by every later step
    reread = sum(c[3] * max(steps - c[0], 1) for c in calls)
    return dict(steps=steps, input=inp, output=out, reasoning=rsn, cost=cost, calls=calls,
                out_chars=sum(c[3] for c in calls), reread_chars=reread)


def main() -> int:
    prefixes = [a for a in sys.argv[1:] if not a.startswith("--")]
    show = "--calls" in sys.argv
    rows = []
    for pre in prefixes:
        for job in sorted(JOBS.glob(pre + "*")):
            setup = "paper" if "-paper-" in job.name else "lumeo" if "-lumeo-" in job.name else "?"
            for trial in sorted(p for p in job.iterdir() if (p / "agent" / "opencode.txt").is_file()):
                b = breakdown(trial)
                b.update(task=trial.name.split("__")[0], setup=setup, job=job.name)
                rows.append(b)
    print("| Task | Setup | Job | Steps | Tool calls | Input tokens | Output+reasoning | Tool output chars | Re-read chars | Cost |")
    print("|---|---|---|---:|---:|---:|---:|---:|---:|---:|")
    for r in sorted(rows, key=lambda r: (r["task"], r["job"])):
        print(f"| {r['task']} | {r['setup']} | {r['job']} | {r['steps']} | {len(r['calls'])} | {r['input']:,} | "
              f"{r['output'] + r['reasoning']:,} | {r['out_chars']:,} | {r['reread_chars']:,} | ${r['cost']:.4f} |")
    if show:
        for r in rows:
            print(f"\n## {r['task']} {r['setup']} {r['job']}")
            for s, tool, what, n in r["calls"]:
                print(f"  step {s:>2} {tool:<6} {n:>7,} chars  {what[:220]}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
