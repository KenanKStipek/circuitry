#!/bin/sh
# Give the agent the open issues that it hasn't had yet, at most 5.
set -eu
cd "$(dirname "$0")"
PATH=$PATH:$HOME/.local/bin:/usr/local/bin
target=you/durations
account=durations-agent
mkdir -p runs
git -C durations pull --quiet upstream main

gh issue list --repo "$target" --limit 200 \
  --json number,title,body,labels > runs/open.json
new=0
for number in $(jq '.[].number' runs/open.json); do
  if [ -e "runs/$number.json" ]; then continue; fi
  if [ "$new" -ge 5 ]; then break; fi
  new=$((new + 1))
  jq --argjson number "$number" '
    (.[] | select(.number == $number)) as $issue
    | {
        number: $number,
        issue: "\($issue.title)\n\n\($issue.body)",
        labels: [$issue.labels[].name],
        open: [.[] | select(.number != $number)
          | "\(.number): \(.title)"]
      }' runs/open.json > "runs/$number.in.json"
  cof run agent.yml "$@" --state "runs/$number.in.json" \
    -e repo=durations -e publish=true \
    -e target="$target" -e account="$account" --no-ask \
    --out "runs/$number.json" --quiet > "runs/$number.log" 2>&1 ||
    echo "Issue $number failed: see runs/$number.log"
done
