# Plugin Extension Guide

Circuitry exposes stable runtime plugin hooks for adding sidecar capabilities without patching core execution logic.

## Contract Version

- Current plugin contract version: `1`
- Reported in run state at `runtime.plugins.contract_version`

## Hook Interface

A plugin must implement all hooks:

```python
class MyPlugin:
    name = "my-plugin"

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
- `runtime_config`
- `environment` — `CircuitryConfig.environment` (`"dev"`/`"prod"`/`"test"`); the
  config-level half of the SQL/`surrealdb`/`clickhouse` persistence plugins'
  `store_raw` cascade (env vars still win — see
  [Runtime Plugin Catalog](runtime-plugins.md))
- `label` — the run's label (`--label`, else the document's rendered `name:`),
  or `None`

A run that fails before its first step, for a missing input or profile, for
example, calls `on_run_start` and then `on_run_failure` with the `error`. `state`
is what there is by then: no effect has a node in it, and `runtime` can lack
what the run didn't get to. When the run fails before its settings are known,
the plugins of the config are called, not those that the document names.

## Per-effect hooks (optional)

Two further hooks bracket every effect. Both are optional and dispatched
behind the same guard: a plugin may implement either, both, or neither, and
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
be entered from several threads at once: a plugin that keeps state across
calls guards it with a lock, as every bundled runtime plugin does.

`state` in these calls has a copy of each container around the effect, with its `meta`,
because the other branches go on writing there. So a hook can go through all of it. Treat it
as read-only: what a hook writes into those copies, or at the top of `state`, is lost, and
what it writes elsewhere can disturb a step that reads the state at that moment.

A `use` effect fires its own pair and its child orchestration's effects fire
theirs inside it, at paths namespaced under the use node: a child effect
`greet` inside `use: sub` reports as `prime.sub.greet`, and a `use` nested in
a `use` composes the same way (`prime.outer.inner.leaf`). The child's *state*
stays isolated — what a plugin receives is the child's own effect node, and
what lands in parent state is still whatever the `outputs:` mapping declares.

Embedded callers get the same two events without writing a plugin, via
`RunRequest.effect_start_observer` and `RunRequest.effect_observer` — both
`(effect_path, effect_node)` callables, composed with (not in place of) any
configured plugins.

## Report hook (optional)

A `report` effect (see `orchestration-reference.md`'s own `report` section)
fires a third, optional hook — never `on_effect_start`/`on_effect_complete`,
so a report never counts as work:

```python
    def on_report(self, *, state, context, report):
        ...
```

Same optionality guard as `on_effect_start`/`on_effect_complete`: a plugin
missing this method is skipped silently, and a plugin written before this
hook existed keeps working untouched. `report` is a dict with the same
fields as the `--events` report line minus its envelope (`v`/`seq`/`ev`):
`ts` (ISO 8601 UTC, millisecond precision), `path`, `level`, `message`, then
either `data` or `data_truncated` (the compact JSON's byte count, past
16 KiB — see [Runtime Plugin Catalog](runtime-plugins.md)'s own note on the
built-ins that forward it). A failure here is logged and isolated exactly
like every other hook; a report must never fail a run.

```python
class MyPlugin:
    name = "my-plugin"

    def on_run_start(self, *, state, context):
        ...

    def on_run_success(self, *, state, context):
        ...

    def on_run_failure(self, *, state, context, error):
        ...

    def on_report(self, *, state, context, report):
        print(f"[{report['level']}] {report['path']}: {report['message']}")
```

Embedded callers get the same event without writing a plugin, via
`RunRequest.report_observer` — the same `(path, level, message, data)`
callable `Store.fire_report` takes, composed with (not in place of) any
configured plugins and with `--events`' own report line.

## Registration

Configure plugin identifiers in `config.json`. An orchestration's own `plugins:` list only loads identifiers that config already lists in `plugins` or `enabled_plugins` (others are skipped with a warning), unless the document is trusted — a file you run by path, or any document once the host sets `trust_orchestration_runtime`:

```json
{
  "plugins": [
    "my_package.plugins:make_plugin"
  ]
}
```

Supported identifier forms:
- `module:attr`
- `module` with exported `plugin` symbol

If `attr` is callable, it is invoked as a zero-arg factory.

## Failure Isolation

Plugin load/hook failures are non-fatal by default and recorded at:
- `runtime.plugins.events[*]`

A name in `plugins` that is no plugin is also one of the run's warnings, with the
file that names it, and `cof doctor` shows it.

Each event includes:
- `plugin`
- `hook`
- `ok`
- `error`

This isolates extension failures from core runtime determinism while keeping failures observable.

## Compatibility Guidance

- Keep plugins idempotent where possible.
- Avoid mutating execution-critical state paths unless explicitly intended.
- Treat hook signatures and contract version as stable API surface.
- Validate plugin behavior with automated tests against both success and failure runs.
