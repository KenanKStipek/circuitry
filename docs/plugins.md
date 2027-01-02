# A recorder of your own

Circuitry tells a recorder what a run does, and the recorder writes it down. [Recorders](recorders.md) has those that come with it. This page is for the case that none of them goes where you want: you write a class in Python, and name its module in your config. That is the only thing that is still called a plugin here.

## A short one

Save this as `my_recorder.py`:

```python
class Recorder:
    name = "my-recorder"

    def on_run_start(self, *, state, context):
        settings = context.runtime_config["runtime_plugins"]["my-recorder"]
        self.file = open(settings["to"], "a")
        print("started", context.orchestration_path, file=self.file)

    def on_run_success(self, *, state, context):
        print("done", file=self.file)
        self.file.close()

    def on_run_failure(self, *, state, context, error):
        print("failed:", error, file=self.file)
        self.file.close()
```

Name it in your config, with its settings beside it:

```json
{"runtime": {"record_to": [{"module": "my_recorder:Recorder", "to": "runs.txt"}]}}
```

Python has to find the module: for a try, `PYTHONPATH=. cof run learn/hello --config config.json`.

## The version

- The version of these hooks: `1`
- Reported in the state of a run at `runtime.plugins.contract_version`

## Hook Interface

A recorder has to have these three hooks:

```python
class MyRecorder:
    name = "my-recorder"

    def on_run_start(self, *, state, context):
        ...

    def on_run_success(self, *, state, context):
        ...

    def on_run_failure(self, *, state, context, error):
        ...
```

Context fields:
- `run_id`
- `orchestration_path`
- `dry_run`
- `validate_only`
- `runtime_config`: the `runtime` of the run. What stands beside `module` is in it under
  `runtime_plugins.<name>`, as you wrote it; each `{"secret": ...}` has its value there.
- `environment`: `"dev"`, `"prod"` or `"test"`, from the config
- `label` — the run's label (`--label`, else the document's rendered `name:`),
  or `None`

A run that fails before its first step, for a missing input or profile, for
example, calls `on_run_start` and then `on_run_failure` with the `error`. `state`
is what there is by then: no effect has a node in it, and `runtime` can lack
what the run didn't get to. When the run fails before its settings are known,
the recorders of the config are called, not those that the document names.

## Per-effect hooks (optional)

Two further hooks bracket every effect. Both are optional and dispatched
behind the same guard: a recorder may have either, both, or neither, and
one written before these hooks existed keeps working untouched.

```python
    def on_effect_start(self, *, state, context, effect_path, effect_node):
        ...

    def on_effect_complete(self, *, state, context, effect_path, effect_result):
        ...
```

- `effect_path` is the canonical dotted path of the effect in state
  (`prime.spin.iter_0.tick`) — identical for both halves of a pair.
- `on_effect_start` fires immediately **before** the effect dispatches,
  carrying the effect's state node as it stands at that moment: the resolved
  adapter and model, the rendered prompt, and — when complexity scoring is
  enabled — the score. Observing a decision *at* dispatch (a routed model, a
  complexity band) happens here.
- `on_effect_complete` fires once the node's `value` is finalized.

The pair is balanced: an effect that fires one fires the other, in that
order, including when the effect fails (the completion then carries
`meta.error`) and for effects inside loops, conditional branches and
reflectors, which nest inside their container's pair — a named `if` and a
`reflector` fire their own pair around everything they run. Effects that fire
neither are the ones that never dispatch, such as a tool in `--dry-run`.

Parallel work reports while it runs. Every effect inside a `flow: tree` loop
or a parallel `dynamic` fires its pair at its full path
(`prime.diagnoses.iter_3.diagnose`) as it starts and lands, not when the
whole container finishes. Those calls come from the worker thread running the
iteration or branch, so pairs from sibling branches interleave and a hook can
be entered from several threads at once: a recorder that keeps state across
calls guards it with a lock, as every recorder of Circuitry does.

`state` in these calls has a copy of each container around the effect, with its `meta`,
because the other branches go on writing there. So a hook can go through all of it. Treat it
as read-only: what a hook writes into those copies, or at the top of `state`, is lost, and
what it writes elsewhere can disturb a step that reads the state at that moment.

A `use` effect fires its own pair and its child orchestration's effects fire
theirs inside it, at paths namespaced under the use node: a child effect
`greet` inside `use: sub` reports as `prime.sub.greet`, and a `use` nested in
a `use` composes the same way (`prime.outer.inner.leaf`). The child's *state*
stays isolated — what a recorder receives is the child's own effect node, and
what lands in parent state is still whatever the `outputs:` mapping declares.

Embedded callers get the same two events without writing a recorder, via
`RunRequest.effect_start_observer` and `RunRequest.effect_observer` — both
`(effect_path, effect_node)` callables, composed with (not in place of) any
configured recorders.

## Report hook (optional)

A `report` effect (see `orchestration-reference.md`'s own `report` section)
fires a third, optional hook — never `on_effect_start`/`on_effect_complete`,
so a report never counts as work:

```python
    def on_report(self, *, state, context, report):
        ...
```

Same optionality guard as `on_effect_start`/`on_effect_complete`: a recorder
missing this method is skipped silently, and a recorder written before this
hook existed keeps working untouched. `report` is a dict with the same
fields as the `--events` report line minus its envelope (`v`/`seq`/`ev`):
`ts` (ISO 8601 UTC, millisecond precision), `path`, `level`, `message`, then
either `data` or `data_truncated` (the compact JSON's byte count, past
16 KiB; [what the recorders of Circuitry do with it](recorders.md#what-becomes-of-a-report)). A failure here is logged and isolated exactly
like every other hook; a report must never fail a run.

```python
class MyRecorder:
    name = "my-recorder"

    def on_run_start(self, *, state, context):
        ...

    def on_run_success(self, *, state, context):
        ...

    def on_run_failure(self, *, state, context, error):
        ...

    def on_report(self, *, state, context, report):
        print(f"[{report['level']}] {report['path']}: {report['message']}")
```

Embedded callers get the same event without writing a recorder, via
`RunRequest.report_observer` — the same `(path, level, message, data)`
callable `Store.fire_report` takes, composed with (not in place of) any
configured recorders and with `--events`' own report line.

## How to name it

`{"module": "..."}` in [`runtime.record_to`](recorders.md#how-to-set-it) can be:

- `module:attr`
- `module`, which then has to have something called `plugin`

If it is a class or a function, it is called without arguments. The same module can be there twice, with other settings: each entry is an object of its own.

If your config has the list `enabled_plugins`, the same text has to be in it.

[The old form](runtime-plugins.md), the list `plugins`, goes on working.

## When it fails

A hook that raises never ends the run. What it said is recorded at:
- `runtime.plugins.events[*]`

A module that isn't there is said before the run, by `cof check` and `cof doctor`, too. In the
old list `plugins`, it is a warning, and the run goes on without it.

Each event includes:
- `plugin`
- `hook`
- `ok`
- `error`

## Compatibility Guidance

- The same run can be told twice, such as after `--resume`: make that no problem.
- Avoid mutating execution-critical state paths unless explicitly intended.
- Treat hook signatures and contract version as stable API surface.
- Test it with a run that succeeds and one that fails.
