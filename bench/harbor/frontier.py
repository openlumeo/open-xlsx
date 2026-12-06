"""Frontier run on Paper's own harness (Harbor + OpenCode), capped. Stdlib only.

    Paper's five models x Paper's 19 xlsx tasks x {paper, lumeo} x 1 trial.
    GLM-5.3-Flash is already done on this harness (jobs/test-glm-*), so this runs the other four:
    Opus 5, GPT-5.6 Sol, Grok 4.6, DeepSeek V4.1 Flash = 152 trials.

Run from bench/harbor in a terminal where OPENROUTER_API_KEY is exported:
    python3 -I frontier.py              run (skips jobs that already finished)
    python3 -I frontier.py --plan       print what would run and the cap check; runs nothing

Spending cap. Harbor has none, so this script keeps one. The reported cost of every trial in
jobs/fr-* is added up before each batch, and a batch (4 tasks, both setups at once = 8 trials)
starts only if   spent + 8 x per-trial bound <= CAP.   The per-trial bound for a model is a
cautious prior until 4 of its trials have finished, then twice the dearest trial seen so far.
Trials already running when the cap is near always finish; nothing is cut off mid-trial.
The key's own credit limit on OpenRouter is the backstop.

Each trial that never reached the grader (for example an OpenCode setup timeout) is re-run
once at the end of its model, in a job named fr-<model>-<setup>-retry1, if the cap allows.

Tables afterwards: python3 -I table.py fr-opus   (likewise fr-gpt, fr-grok, fr-deepseek, test-glm)
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
CAP_USD = float(os.environ.get("CAP_USD", "30"))
JOBS = Path(os.environ.get("JOBS_DIR", HERE / "jobs"))
LOGS = JOBS.parent / "logs"
HARBOR = os.environ.get("HARBOR", str(Path.home() / ".local/bin/harbor"))
EVALS = Path(os.environ.get("PAPER_EVALS", Path(__file__).resolve().parents[2].parent / "paper-office-evals"))
EVALS = EVALS / "paper-xlsx" / "02-paper-instruments"
SETUPS = {
    "paper": (EVALS / "tasks", EVALS / "skill" / "xlsx"),
    "lumeo": (HERE / "04-lumeo" / "tasks", HERE / "skill" / "lumeo-office"),
}
# (short name, OpenRouter id, cautious per-trial bound in USD until 4 trials are seen)
MODELS = [
    ("opus", "anthropic/claude-opus-5", 1.00),
    ("gpt", "openai/gpt-5.6-sol", 1.00),
    ("grok", "x-ai/grok-4.6", 0.50),
    ("deepseek", "deepseek/deepseek-v4.1-flash", 0.05),
]
BATCH = 4
CONCURRENCY = 4  # per job; the two setups of a batch run at the same time, so 8 containers
SETUP_MULT = 6   # OpenCode installs itself in each container; 8 at once need more than 360 s


def trial_results(prefix: str):
    for root in (JOBS, JOBS.parent / "jobs-incomplete"):
        for p in sorted(root.glob(prefix + "*/*/result.json")):
            try:
                yield p, json.loads(p.read_text())
            except Exception:
                continue


def cost(r) -> float:
    return float((r.get("agent_result") or {}).get("cost_usd") or 0.0)


def spent() -> float:
    return sum(cost(r) for _, r in trial_results("fr-"))


def bound(short: str, prior: float) -> float:
    costs = [cost(r) for _, r in trial_results(f"fr-{short}-")]
    return prior if len(costs) < 4 else max(2 * max(costs), 0.001)


def job_done(name: str) -> bool:
    """Harbor writes the job's result.json when the job starts; it is done once finished_at is set."""
    try:
        return bool(json.loads((JOBS / name / "result.json").read_text()).get("finished_at"))
    except Exception:
        return False


def invalid_tasks(short: str, setup: str) -> list[str]:
    """Tasks of this model and setup with no graded trial in any job."""
    best = {}
    for _, r in trial_results(f"fr-{short}-{setup}-"):
        task = (r.get("task_name") or "").split("/")[-1]
        best[task] = best.get(task, False) or bool(r.get("reward_valid"))
    return sorted(t for t, ok in best.items() if not ok)


def start_job(name: str, model: str, setup: str, tasks: list[str], env) -> subprocess.Popen:
    tasks_dir, skill = SETUPS[setup]
    part = JOBS / name
    if part.exists() and not job_done(name):  # an interrupted earlier attempt: keep it, out of the way
        dest = JOBS.parent / "jobs-incomplete" / f"{name}-{int(time.time())}"
        dest.parent.mkdir(exist_ok=True)
        part.rename(dest)
    cmd = [HARBOR, "run", "-p", str(tasks_dir)]
    for t in tasks:
        cmd += ["-i", t]
    cmd += ["--skill", str(skill), "-a", "opencode", "-m", f"openrouter/{model}",
            "--api-key-name", "OPENROUTER_API_KEY", "-e", "docker", "-n", str(CONCURRENCY),
            "--agent-setup-timeout-multiplier", str(SETUP_MULT), "-y", "-o", str(JOBS),
            "--job-name", name]
    LOGS.mkdir(exist_ok=True)
    log = open(LOGS / f"{name}.log", "w")
    return subprocess.Popen(cmd, env=env, stdout=log, stderr=subprocess.STDOUT)


def run_pair(jobs: list[tuple[str, str, str, list[str]]], env, plan: bool) -> None:
    """Start the given (name, model, setup, tasks) jobs together and wait for all of them."""
    todo = [j for j in jobs if not job_done(j[0])]
    for j in jobs:
        if job_done(j[0]):
            print(f"   {j[0]}: already done, skipped")
    if plan or not todo:
        for name, _, _, tasks in todo:
            print(f"   would run {name}: {' '.join(tasks)}")
        return
    t0 = time.time()
    procs = [(j[0], start_job(*j, env)) for j in todo]
    for name, p in procs:
        code = p.wait()
        print(f"   {name}: harbor exit {code} (log: logs/{name}.log)")
    print(f"   batch took {(time.time() - t0) / 60:.1f} min; spend so far ${spent():.4f} of ${CAP_USD:.2f}")


def main() -> int:
    plan = "--plan" in sys.argv
    if not plan and not os.environ.get("OPENROUTER_API_KEY"):
        print("OPENROUTER_API_KEY is not set in this terminal. Nothing was run.", file=sys.stderr)
        return 2
    env = {k: v for k, v in os.environ.items() if k != "OPENAI_API_KEY"}  # never send it to OpenRouter
    for setup, (tasks_dir, skill) in SETUPS.items():
        if not tasks_dir.is_dir() or not skill.is_dir():
            print(f"missing {setup} tasks or skill: {tasks_dir} {skill}", file=sys.stderr)
            return 2
    tasks = sorted(p.name for p in SETUPS["paper"][0].iterdir() if p.is_dir())
    if len(tasks) != 19 or tasks != sorted(p.name for p in SETUPS["lumeo"][0].iterdir() if p.is_dir()):
        print("expected the same 19 tasks in both setups", file=sys.stderr)
        return 2
    batches = [tasks[i:i + BATCH] for i in range(0, len(tasks), BATCH)]
    print(f"frontier run: {len(MODELS)} models x 19 tasks x 2 setups; cap ${CAP_USD:.2f}; spent ${spent():.4f}")
    stopped = False
    for short, model, prior in MODELS:
        print(f"== {short} ({model})")
        for b, batch in enumerate(batches, 1):
            names = [f"fr-{short}-{s}-b{b}" for s in SETUPS]
            need = sum(len(batch) for n in names if not job_done(n)) * bound(short, prior)
            if need and spent() + need > CAP_USD:
                print(f"== cap: batch {b} of {short} needs up to ${need:.2f}, spent ${spent():.4f}; stopping")
                stopped = True
                break
            print(f"-- batch {b}/{len(batches)} ({len(batch)} tasks, both setups; worst case ${need:.2f})")
            run_pair([(n, model, s, batch) for n, s in zip(names, SETUPS)], env, plan)
        if stopped:
            break
        retry = [(f"fr-{short}-{s}-retry1", model, s, invalid_tasks(short, s)) for s in SETUPS]
        retry = [j for j in retry if j[3] and not job_done(j[0])]
        if retry:
            need = sum(len(j[3]) for j in retry) * bound(short, prior)
            if spent() + need > CAP_USD:
                print(f"== cap: retry of {short} needs up to ${need:.2f}; skipped")
                stopped = True
                break
            print(f"-- retry of trials that were not graded: {[(j[2], j[3]) for j in retry]}")
            run_pair(retry, env, plan)
    print(f"{'stopped at the cap' if stopped else 'done'}; spend ${spent():.4f} of ${CAP_USD:.2f}")
    print("tables: python3 -I table.py fr-opus | fr-gpt | fr-grok | fr-deepseek | test-glm")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
