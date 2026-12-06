"""Five-model report from the Harbor + OpenCode jobs (stdlib only, no network).

Run: python3 -I report.py            prints Markdown
     python3 -I report.py --json     prints the per-trial rows as JSON

Models and job prefixes: Opus 5 (fr-opus), GPT-5.6 Sol (fr-gpt), Grok 4.6 (fr-grok),
DeepSeek V4.1 Flash (fr-deepseek), GLM-5.3-Flash (test-glm). One graded trial per model, task
and setup. A trial that never reached the grader (rate limit, setup timeout) was re-run once;
the graded trial is the one counted, and the cost of the ungraded attempt is reported apart.
Tokens are input + output as OpenCode reports them (input includes cached tokens).
"""
from __future__ import annotations

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # so `python3 -I` finds summarize.py
from summarize import summarize  # noqa: E402

JOBS = Path(__file__).resolve().parent / "jobs"
MODELS = [("Opus 5", "fr-opus"), ("GPT-5.6 Sol", "fr-gpt"), ("Grok 4.6", "fr-grok"),
          ("DeepSeek V4.1 Flash", "fr-deepseek"), ("GLM-5.3-Flash", "test-glm")]
SETUPS = ("paper", "lumeo")


def load():
    rows, wasted = {}, []
    for model, prefix in MODELS:
        for job in sorted(JOBS.glob(prefix + "-*")):
            setup = next((s for s in SETUPS if f"-{s}-" in job.name), None)
            if not setup:
                continue
            for trial in sorted(p for p in job.iterdir() if (p / "result.json").is_file()):
                r = json.loads((trial / "result.json").read_text())
                s = summarize(trial)
                s.update(model=model, setup=setup, job=job.name, valid=bool(r.get("reward_valid")),
                         tokens=(s["in"] or 0) + (s["out"] or 0))
                fp = trial / "verifier" / "treatment-fingerprint-after.json"
                g = trial / "verifier" / "grading.json"
                if fp.is_file():
                    f = json.loads(fp.read_text())
                    s["integrity"] = bool(f.get("matches_baseline") and f.get("matches_expected_identity")
                                          and not f.get("identity_errors") and not f.get("differences"))
                if g.is_file():
                    gj = json.loads(g.read_text())
                    s["failed_checks"] = list(gj.get("hard_failures") or []) + [
                        c.get("name") for c in gj.get("checks") or [] if not c.get("passed", True)]
                key = (model, s["task"], setup)
                if not s["valid"]:
                    wasted.append(s)
                elif key in rows:
                    raise SystemExit(f"two graded trials for {key}")
                else:
                    rows[key] = s
    return rows, wasted


def main() -> int:
    rows, wasted = load()
    if "--json" in sys.argv:
        print(json.dumps({"graded": list(rows.values()), "ungraded": wasted}, indent=1, default=str))
        return 0
    tasks = sorted({k[1] for k in rows})
    print(f"Graded trials: {len(rows)} (expected {len(MODELS) * len(tasks) * 2}); ungraded attempts: {len(wasted)}")
    bad = [r for r in rows.values() if r.get("integrity") is not True]
    print(f"Integrity check (installed library unchanged and as expected) failed or missing: {len(bad)}")
    print()
    print("| Model | Setup | Passed | Mean tokens | Total cost | Mean tool calls | Mean agent time (s) | Raw-XML runs | Skill loaded |")
    print("|---|---|---:|---:|---:|---:|---:|---:|---:|")
    tot = {s: [0, 0, 0.0, 0] for s in SETUPS}
    for model, _ in MODELS:
        for setup in SETUPS:
            rs = [rows[(model, t, setup)] for t in tasks if (model, t, setup) in rows]
            if not rs:
                continue
            p = sum(1 for r in rs if r["reward"] == 1.0)
            n = len(rs)
            tot[setup][0] += p; tot[setup][1] += n
            tot[setup][2] += sum(r["cost"] or 0 for r in rs); tot[setup][3] += sum(r["tokens"] for r in rs)
            print(f"| {model} | {setup} | {p} of {n} | {sum(r['tokens'] for r in rs) / n:,.0f} | "
                  f"${sum(r['cost'] or 0 for r in rs):.2f} | {sum(r['calls'] for r in rs) / n:.1f} | "
                  f"{sum(r['wall'] or 0 for r in rs) / n:.0f} | {sum(1 for r in rs if r['raw'])} | "
                  f"{sum(1 for r in rs if r['skill'] != '-')} of {n} |")
    for setup in SETUPS:
        p, n, c, t = tot[setup]
        print(f"| **All five** | {setup} | {p} of {n} ({100 * p / n:.1f}%) | {t / n:,.0f} | ${c:.2f} | | | | |")
    print()
    print("| Task | " + " | ".join(f"{m} P | {m} L" for m, _ in MODELS) + " |")
    print("|---|" + "---|" * (2 * len(MODELS)))
    for t in tasks:
        cells = []
        for m, _ in MODELS:
            for s in SETUPS:
                r = rows.get((m, t, s))
                cells.append("-" if r is None else "pass" if r["reward"] == 1.0 else "FAIL")
        print(f"| {t} | " + " | ".join(cells) + " |")
    print()
    print("Failures:")
    for (m, t, s), r in sorted(rows.items(), key=lambda kv: (kv[0][2], kv[0][1], kv[0][0])):
        if r["reward"] != 1.0:
            print(f"- {s} | {t} | {m}: {'; '.join(str(x) for x in r.get('failed_checks') or ['?'])}")
    print()
    print("Ungraded attempts (re-run once, cost not in the table above):")
    for r in wasted:
        print(f"- {r['setup']} | {r['task']} | {r['model']}: {r['error']} ${r['cost'] or 0:.3f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
