# Fixture runs for the design frames

The runs the frames in `../frames/` were drawn from, recorded with the scripted adapter from `demo.yml`,
`config.json` and `replies.yaml` (see the design document's Appendix B):

- `run2/`: the good run the single-run frames show, frozen 3.62 s after its `run_start`.
- `run/`: the failed run.
- `run3/`: another good run.
- `hist/`: three history runs (`run-h1..3`, with their configs and replies) whose per-step medians are the
  frames' "usual"; `history.json` is the builders' own summary of those medians.

Absolute paths inside the recorded state were replaced with neutral ones; nothing else was edited.

## `levels/` — a nested chain loop and a parallel section

`levels/run/`: one run of `levels/demo.yml` on cof with the scripted adapter (issue #863) -- a `while` loop (`rounds`, capped at 3, stopped by its own condition after 2) of `use` children, each holding an `each` loop (`items`) over three topics with a prompt (`ask`) and two tools (`check`, `save`, 2 s each) per item; then a four-wide tree `dynamic` (`prep`) whose branches are `use` children of one to two steps each (`index`, `tests` -- itself an `each` loop of three cases, `lint`, `fetch`); then a `finally:` step (`ready`). `events.jsonl` is the whole run's own stream; `state.live-nested.json` is the live state 17.5 s in (round 2 of its own cap of 3, item 2 of 3, its second step running 1.2 s into its own 2 s) and `state.live-parallel.json` is the live state 25.5 s in (`prep` running, `tests` and `lint` each 1.2 s into a running step, `index` and `fetch` already done). Absolute paths inside both states were replaced with a neutral `/tmp/osi-demo/levels` prefix; nothing else was edited.

## `streaming/` — a running streamed prompt inside a labelled loop pass

A moment of a prompt streaming its reply (issue #864): `streaming.yml`, a labelled
`each` loop (`parts`, over `roof` then `door`) whose body reports (`drawing the roof`), asks a prompt
through the `pi` adapter (`config.json`'s own `default_adapter`), and runs a `sleep` tool. The prompt's
own model is `staged`, answered by `fakes/pi`, a staged `pi` kept beside the fixture: a real subprocess
that prints `pi`'s own JSON-mode event lines (`tests/conformance/cases/c856-pi-stream/fakes/pi`'s shapes,
without the pauses) with real `time.sleep`s between them, so a poll of `--live-state` genuinely catches the
model mid-reply rather than a timing faked after the fact.

`events.jsonl` and `state.live.json` are frozen the instant the first pass's prompt is a few seconds into
writing its reply: `phase` is already `"writing"`, `thinking_chars` and both `text_tail`/`thinking_tail`
are present, and `text_tail` is neither empty nor the whole reply. `stdout.txt`/`stderr.txt` are empty --
`cof run --quiet` writes nothing to either. Recorded with
`python oscilloscope/scripts/record_fixtures.py --streaming-design-fixture`: it records into a scratch
directory and only replaces the committed `events.jsonl`/`state.live.json`/`stdout.txt`/`stderr.txt` once
the real run has actually finished, so a crashed or killed-early recording never corrupts the last good
fixture. `streaming.yml`, `config.json` and `fakes/pi` are themselves committed inputs the recording step
reads unchanged. Absolute paths inside the recorded state were replaced with `<SCRUBBED>`; nothing else was
edited.

## `multi/` — six orchestrations at once (the Select and All frames)

`multi/snap6/` is the moment the `select--*` and `all--*` frames show: six orchestrations (`triage.yml` twice with two
configs, `digest.yml`, `review.yml`, `summarize.yml`, `classify.yml`) launched together by `multi/launch6.sh`, four on
cof and two on electricity, snapshotted 2.8 s after launch. `snap6/manifest.json` is what the launcher knew at launch
(document, config, engine, run directory, pid) and stands in for the run registry; `snap6/taken-at` is the snapshot
instant (Unix seconds); each `snap6/<key>/` holds that run's `events.jsonl` and `state.live.json` as of the snapshot,
plus the engine's `stdout.txt`/`stderr.txt`. The documents, their six configs and the scripted `replies-*.yaml` the
runs used sit beside them. Absolute paths inside the live states, configs and the launcher were rewritten to a neutral
`/tmp/osi-demo/...` prefix; pids, run ids, timestamps and token figures are the recorded ones.

## `long/` — a run of several minutes (issue #862's `signal--long--*` and `signal--ended--187x61`)

A dozen prompts from 50 to 19,500 sent tokens, sleep tools between them, in one loop of four sequential
passes (`do.yml`, `config.json`, `replies.yaml`), recorded the same way as the runs above: `cof` with the
scripted adapter, polling `--live-state`, started and left to finish on its own -- about four minutes end to
end. `state.live.json` and `events.jsonl` are the run's own final ones; the `signal--long--*` frames freeze it
232 s in (its own last burst, 19,500 sent tokens, already finished; only the pass's own closing sleep still
running), and `signal--ended--187x61` shows it after `run_end`. This document has no history of its own, so
Usual and ETA read `—` in those frames. Absolute paths and the recording machine's own username were scrubbed
the same way the runs above were.

## `lanes/` — a long workflow: phases as `use` children, parallel calls inside them (issue #941)

`lanes/change.yml` is shaped like a long agent workflow, scaled down to a little over two minutes. Its phases are
`use` children (`lanes/parts/<phase>.yml`), each with a `description:`: `intake`, `plan`, `setup`, `build`, `check`,
`fix`, `verify`, `ship`, then `release` and `report` in `finally:`. Between and inside them are named `if`s, of which
some take `then` and some `else`. Each engine's directory (`cof/`, `electricity/`) holds one run of it, as four moments:

- `build/`: both repositories at their files, at least six prompts running (some thinking, at least one a while into
  writing), at least four finished, at least four still waiting. `compile` and `test` come after them.
- `check/`: all three branches of the parallel `sweep` running: `inspect` with a prompt per file in both repositories,
  `checks` with two shell checks running in each and one finished, and `typed`.
- `verify/`: the one agent running alone, at least four turns in, with a tool call running.
- `ended/`: the finished run. One check failed under `on_error: continue` (`coverage` in `repo-b`), and `fix` fixed it.

A running moment holds `state.live.json` as the engine had written it at that instant, `events.jsonl` up to it,
`taken-at` (the instant, in Unix seconds) and `transcripts/`, the agents' own transcripts up to it. Times that still run
are measured to `taken-at`. `ended/` holds the same with the run's `state.json`.

`lanes/hist/run-h1` to `run-h10` are ten earlier runs of the same document on cof, for the usual times: each one's final
state (`state.live.json`), run at its own pace from 0.88 to 1.21 times the recorded run's. The checks found something in
four of them; in the other six they all passed and `fix` did nothing.

`needs_plan` and the release note are answered by the scripted adapter from `replies.yaml`. A scripted reply arrives all
at once, so every prompt meant to be seen running goes to the `pi` adapter instead, and the agent steps to the `agent`
tool. Both reach `fakes/pi`, and the shell steps reach `fakes/task`: staged commands with real pauses between their
lines, which reach no network. `STAGED_PACE` scales the pauses (`fakes/staging.py`), and `STAGED_FAILURE` names the task
that fails.

Record it, with `cof` and `electricity` on `PATH`, with
`python oscilloscope/scripts/record_fixtures.py --lanes-design-fixture`: the ten history runs side by side, then one run
on each engine, about seven and a half minutes in all. The committed runs are replaced only once every run has finished.
Absolute paths were replaced with `<SCRUBBED>`. The runs were recorded before the engines kept a failed step's exit code,
so `meta.exit_code` of the failed `coverage` check was set by hand to the `1` its `error` names, in `verify/` and
`ended/` on both engines and in the four history runs where it failed; a new recording has it by itself. Nothing else
was edited.
`python oscilloscope/scripts/record_fixtures.py --check-no-leaked-paths` checks the committed files for one.
