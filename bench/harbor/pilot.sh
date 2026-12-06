#!/bin/sh
# Pilot on Paper's own harness (Harbor + OpenCode), Paper's tasks and graders, run the way
# Paper's eval README runs them. Small on purpose: does OpenCode use Lumeo's skill, and
# what does a run cost?
#
#   GLM-5.3-Flash  x 3 tasks x {paper, lumeo} x 1  = 6 trials
#   Sonnet 5.5     x 1 task  x {paper, lumeo} x 1  = 2 trials
#
# Run from bench/harbor with OPENROUTER_API_KEY exported in this terminal:
#   sh pilot.sh          all four jobs
#   sh pilot.sh glm      only the two GLM jobs again, as pilot-*-glm-2 (after setup timeouts)
# Results: bench/harbor/jobs/pilot-*/ (Harbor's job folders).  Summary: python3 -I summarize.py
#
# Harbor has no spending cap of its own; the cap is the key's own credit limit. Each trial
# has Paper's task timeout (3600 s for the agent).
set -eu
cd "$(dirname "$0")"

if [ -z "${OPENROUTER_API_KEY:-}" ]; then
  echo "OPENROUTER_API_KEY is not set in this terminal. Nothing was run." >&2
  exit 2
fi
# Harbor falls back to OPENAI_API_KEY when it cannot find the provider key; never send
# that one to OpenRouter.
unset OPENAI_API_KEY || true

HARBOR="${HARBOR:-$HOME/.local/bin/harbor}"
EVALS="${PAPER_EVALS:-$PWD/../../../paper-office-evals}/paper-xlsx/02-paper-instruments"
PAPER_TASKS="$EVALS/tasks"
PAPER_SKILL="$EVALS/skill/xlsx"
LUMEO_TASKS="$PWD/04-lumeo/tasks"
LUMEO_SKILL="$PWD/skill/lumeo-office"

[ -d "$LUMEO_TASKS" ] || { echo "run: python3 -I make_lumeo_treatment.py first" >&2; exit 2; }

run() { # job-name model tasks-dir skill-dir task...
  name=$1; model=$2; tasks=$3; skill=$4; shift 4
  filters=""
  for t in "$@"; do filters="$filters -i $t"; done
  echo "== $name: $model on $*"
  # shellcheck disable=SC2086
  "$HARBOR" run -p "$tasks" $filters --skill "$skill" \
    -a opencode -m "openrouter/$model" --api-key-name OPENROUTER_API_KEY \
    -e docker -n 2 --agent-setup-timeout-multiplier 3 -y -o jobs --job-name "$name" || echo "   (harbor exit $?)"
}

T3="revenue-plan-row-insertion formula-error-review chart-series-update"
# OpenCode is installed inside each container at setup (Harbor default: 360 s). Three
# parallel installs timed out in the first pilot, so setup gets 3x and two run at a time.
if [ "${1:-}" = glm ]; then
  # shellcheck disable=SC2086
  run pilot-paper-glm-2 z-ai/glm-5.3-flash "$PAPER_TASKS" "$PAPER_SKILL" $T3
  # shellcheck disable=SC2086
  run pilot-lumeo-glm-2 z-ai/glm-5.3-flash "$LUMEO_TASKS" "$LUMEO_SKILL" $T3
  echo "pilot (glm) done; summary: python3 -I summarize.py"
  exit 0
fi
# shellcheck disable=SC2086
run pilot-paper-glm  z-ai/glm-5.3-flash          "$PAPER_TASKS" "$PAPER_SKILL" $T3
# shellcheck disable=SC2086
run pilot-lumeo-glm  z-ai/glm-5.3-flash          "$LUMEO_TASKS" "$LUMEO_SKILL" $T3
run pilot-paper-sonnet anthropic/claude-sonnet-5.5 "$PAPER_TASKS" "$PAPER_SKILL" revenue-plan-row-insertion
run pilot-lumeo-sonnet anthropic/claude-sonnet-5.5 "$LUMEO_TASKS" "$LUMEO_SKILL" revenue-plan-row-insertion
echo "pilot done; summary: python3 -I summarize.py"
