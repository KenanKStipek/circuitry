#!/bin/sh
# Give the agent one issue from GitHub:  sh issue.sh 7
set -eu
repo=durations
number=$1
shift
mkdir -p runs

(cd "$repo" && gh issue view "$number" \
  --json title,body,labels) > "runs/$number.issue.json"
(cd "$repo" && gh issue list --limit 200 \
  --json number,title) > runs/open.json

jq --argjson number "$number" --slurpfile open runs/open.json '{
  issue: "\(.title)\n\n\(.body)",
  labels: [.labels[].name],
  open: [$open[0][] | select(.number != $number)
    | "\(.number): \(.title)"]
}' "runs/$number.issue.json" > "runs/$number.in.json"

cof run triage.yml --state "runs/$number.in.json" \
  -e repo="$repo" --out "runs/$number.json" --quiet "$@"
jq -r .prime.summary.value "runs/$number.json"
