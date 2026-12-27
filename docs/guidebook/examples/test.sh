#!/bin/sh
# Run the agent with the answers of an old run, on a copy.
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git clone --quiet durations "$work/durations"

cof run triage.yml --adapter scripted --config tests/config.json \
  --state tests/1h30m.in.json -e repo="$work/durations" \
  --out "$work/run.json" --quiet

jq --exit-status '
  (.prime.look.bug.value.failures | length) == 2
  and .prime.repair.value.passed
  and .prime.known.real.value == [103, 121]
  and (.prime.repair.attempts.iter_0.code.meta.prompt_sent
    | contains("Line 10"))
' "$work/run.json"
test ! -e "$work/agent-bench"
