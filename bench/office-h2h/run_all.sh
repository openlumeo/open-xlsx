#!/bin/sh
# Run every measurement; results land in results/*.json. See RESULTS.md.
set -eu
cd "$(dirname "$0")"
PY=venvs/openpyxl/bin/python
$PY -I env.py
$PY -I run_tasks.py          # 1 + 5
$PY -I formula_values.py     # 2 + 5
$PY -I hostile.py            # 3
$PY -I perf.py 5             # 4
