#!/bin/sh
# One-time setup: separate uv venvs per library (paper-xlsx refuses to import
# next to upstream openpyxl) and release builds of the Lumeo CLI and oracle.
# Network: PyPI (packages) and, if not cached, crates.io. No paid API, no LLM.
set -eu
cd "$(dirname "$0")"
REPO=$(cd ../.. && pwd)

uv venv --python 3.13 venvs/paper
uv pip install --python venvs/paper/bin/python paper-xlsx==0.2.2 Pillow==12.3.0 lxml==6.1.1  # as in Paper's task image
uv venv --python 3.13 venvs/openpyxl
uv pip install --python venvs/openpyxl/bin/python openpyxl==3.1.5
uv venv --python 3.13 venvs/formulas
uv pip install --python venvs/formulas/bin/python "formulas[excel]==1.3.4"

(cd "$REPO" && cargo build --release -p lumeo-xlsx-cli && cargo build --release -p lumeo-calc --examples)
(cd ironcalc-oracle && CARGO_TARGET_DIR="$REPO/target/bench" cargo build --release)
