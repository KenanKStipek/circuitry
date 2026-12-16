# Fixture runs for the design frames

The runs the frames in `../frames/` were drawn from, recorded with the scripted adapter from `demo.yml`,
`config.json` and `replies.yaml` (see the design document's Appendix B):

- `run2/`: the good run the single-run frames show, frozen 3.62 s after its `run_start`.
- `run/`: the failed run (`tape--failed`).
- `run3/`: another good run.
- `hist/`: three history runs (`run-h1..3`, with their configs and replies) whose per-step medians are the
  frames' "usual"; `history.json` is the builders' own summary of those medians.

Absolute paths inside the recorded state were replaced with neutral ones; nothing else was edited.

## `levels/` — a nested chain loop and a parallel section (the new Flow frames)

`levels/run/`: one run of `levels/demo.yml` on cof with the scripted adapter (issue #863) -- a `while` loop (`rounds`, capped at 3, stopped by its own condition after 2) of `use` children, each holding an `each` loop (`items`) over three topics with a prompt (`ask`) and two tools (`check`, `save`, 2 s each) per item; then a four-wide tree `dynamic` (`prep`) whose branches are `use` children of one to two steps each (`index`, `tests` -- itself an `each` loop of three cases, `lint`, `fetch`); then a `finally:` step (`ready`). `events.jsonl` is the whole run's own stream; `state.live-nested.json` is the live state 17.5 s in (round 2 of its own cap of 3, item 2 of 3, its second step running 1.2 s into its own 2 s) and `state.live-parallel.json` is the live state 25.5 s in (`prep` running, `tests` and `lint` each 1.2 s into a running step, `index` and `fetch` already done) -- the moments `flow--nested--187x61` and `flow--parallel--187x61` freeze. Absolute paths inside both states were replaced with a neutral `/tmp/osi-demo/levels` prefix; nothing else was edited.

## `multi/` — six orchestrations at once (the Select and All frames)

`multi/snap6/` is the moment the `select--*` and `all--*` frames show: six orchestrations (`triage.yml` twice with two
configs, `digest.yml`, `review.yml`, `summarize.yml`, `classify.yml`) launched together by `multi/launch6.sh`, four on
cof and two on electricity, snapshotted 2.8 s after launch. `snap6/manifest.json` is what the launcher knew at launch
(document, config, engine, run directory, pid) and stands in for the run registry; `snap6/taken-at` is the snapshot
instant (Unix seconds); each `snap6/<key>/` holds that run's `events.jsonl` and `state.live.json` as of the snapshot,
plus the engine's `stdout.txt`/`stderr.txt`. The documents, their six configs and the scripted `replies-*.yaml` the
runs used sit beside them. Absolute paths inside the live states, configs and the launcher were rewritten to a neutral
`/tmp/osi-demo/...` prefix; pids, run ids, timestamps and token figures are the recorded ones.
