#!/bin/sh
# Paid test on Paper's harness (Harbor + OpenCode) with one inexpensive model, capped.
#
#   GLM-5.3-Flash x Paper's 19 xlsx tasks x {paper, lumeo} x 1 trial = 38 trials
#
# Harbor has no spending cap, so tasks run in batches of 4 (Paper's setup, then Lumeo's,
# for the same batch) and the reported cost of this test is added up after every job.
# A new batch starts only while that total is below STOP_USD (default 0.80), which keeps
# the whole test under CAP_USD (default 1.00): in the pilot one GLM trial cost at most
# $0.012, so one batch (8 trials) costs about $0.10 at most.
#
# Run from bench/harbor with OPENROUTER_API_KEY exported in this terminal:
#   sh cheap_test.sh
# Table: python3 -I table.py test-glm
set -eu
cd "$(dirname "$0")"

if [ -z "${OPENROUTER_API_KEY:-}" ]; then
  echo "OPENROUTER_API_KEY is not set in this terminal. Nothing was run." >&2
  exit 2
fi
unset OPENAI_API_KEY || true   # Harbor's fallback key; never send it to OpenRouter

MODEL="${MODEL:-z-ai/glm-5.3-flash}"
CAP_USD="${CAP_USD:-1.00}"
STOP_USD="${STOP_USD:-0.80}"
HARBOR="${HARBOR:-$HOME/.local/bin/harbor}"
EVALS="${PAPER_EVALS:-$PWD/../../../paper-office-evals}/paper-xlsx/02-paper-instruments"
PAPER_TASKS="$EVALS/tasks"
PAPER_SKILL="$EVALS/skill/xlsx"
LUMEO_TASKS="$PWD/04-lumeo/tasks"
LUMEO_SKILL="$PWD/skill/lumeo-office"
[ -d "$LUMEO_TASKS" ] || { echo "run: python3 -I make_lumeo_treatment.py first" >&2; exit 2; }

spent() {
  python3 -I - <<'EOF'
import json
from pathlib import Path
tot = 0.0
for p in Path("jobs").glob("test-glm-*/*/result.json"):
    try:
        tot += (json.loads(p.read_text()).get("agent_result") or {}).get("cost_usd") or 0
    except Exception:
        pass
print(f"{tot:.4f}")
EOF
}
below() { python3 -I -c "import sys; sys.exit(0 if float('$1') < float('$2') else 1)"; }

run() { # job-name tasks-dir skill-dir task...
  name=$1; tasks=$2; skill=$3; shift 3
  if [ -f "jobs/$name/result.json" ]; then echo "== $name: already done, skipped"; return 0; fi
  filters=""
  for t in "$@"; do filters="$filters -i $t"; done
  echo "== $name: $MODEL on $*"
  # shellcheck disable=SC2086
  "$HARBOR" run -p "$tasks" $filters --skill "$skill" \
    -a opencode -m "openrouter/$MODEL" --api-key-name OPENROUTER_API_KEY \
    -e docker -n 4 --agent-setup-timeout-multiplier 4 -y -o jobs --job-name "$name" || echo "   (harbor exit $?)"
  echo "   test spend so far: \$$(spent) (stops new batches at \$$STOP_USD; cap \$$CAP_USD)"
}

set -- $(ls "$PAPER_TASKS")
[ "$#" -eq 19 ] || { echo "expected Paper's 19 tasks, found $#" >&2; exit 2; }
b=0
while [ "$#" -gt 0 ]; do
  b=$((b + 1)); batch=""
  for i in 1 2 3 4; do [ "$#" -gt 0 ] && { batch="$batch $1"; shift; }; done
  s=$(spent)
  if ! below "$s" "$STOP_USD"; then
    echo "== stopping before batch $b: test spend \$$s reached \$$STOP_USD"
    break
  fi
  # shellcheck disable=SC2086
  run "test-glm-paper-b$b" "$PAPER_TASKS" "$PAPER_SKILL" $batch
  # shellcheck disable=SC2086
  run "test-glm-lumeo-b$b" "$LUMEO_TASKS" "$LUMEO_SKILL" $batch
done
echo "test done (spend \$$(spent)); table: python3 -I table.py test-glm"
