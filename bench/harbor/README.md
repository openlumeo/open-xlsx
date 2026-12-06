# Paper's harness: Harbor + OpenCode (xlsx)

The scripts behind the model comparison in `../RESULTS.md`, as they ran.

- `make_lumeo_treatment.py` builds the Lumeo setup from Paper's `02-paper-instruments` setup for the xlsx tasks. Its
  docstring lists exactly what differs from Paper's (the library layer of the task image, Paper's
  integrity check extended to the Lumeo build, the guide); every other file is compared with Paper's,
  byte for byte, and the script stops on any other difference.
- Runs: `pilot.sh` and `cheap_test.sh` (one model), `frontier.py` (the four other models, with a spending cap); tables with `table.py`, `report.py` and `summarize.py`.
- `show_trial.py` and `token_breakdown.py` read one trial's agent log.

Needs Harbor (`uv tool install harbor`, 0.27.0 was used), Docker, Paper's eval repository (MIT) in
`PAPER_EVALS` (default `../paper-office-evals` next to this repository) and an OpenRouter key in
`OPENROUTER_API_KEY` for the paid runs. Harbor has no spending cap of its own.

Not runnable as-is from this repository: the scripts install a Linux build of the CLI and Python wheel
made by a builder image of the development repository (`bench/agent-ab/`, not exported), and they use
the names of that time (`lumeo-office`, `lumeo_office`). Job folders (`jobs/`), logs, builds and the
generated setups are not included.
