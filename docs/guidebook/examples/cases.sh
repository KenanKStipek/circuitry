#!/bin/sh
# Ask for the kind of issues that we know, and count:
#   sh cases.sh --model molmo3:8b
set -eu
mkdir -p runs
right=0
total=$(jq length cases.json)
for n in $(seq 0 $((total - 1))); do
  jq ".[$n] | {issue}" cases.json > runs/case.json
  want=$(jq -r ".[$n].kind" cases.json)
  got=$(cof run triage.yml --profile facts-only --json \
    --state runs/case.json "$@" 2>> runs/cases.log |
    jq -r .prime.facts.value.kind)
  if [ "$got" = "$want" ]; then right=$((right + 1))
  else echo "$want, not $got: $(jq -r .issue runs/case.json)"; fi
done
echo "$right of $total"
