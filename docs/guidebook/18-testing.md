# Testing

You can test a document before it costs anything, and without waiting for a model. This chapter shows three ways: a dry run, a model that answers from a file, and a check that a step makes on its own result.

## Dry runs

`cof run … --dry-run` executes the whole orchestration without calling a model: every prompt writes `value: null` and a `meta` block with the rendered `prompt_sent`; CEL conditions evaluate for real, while model-mode and decision-mode ones take a fixed answer (an `if` takes `then`, a `while` stops after its minimum passes); `each` loops iterate whatever collection is already in `input`; tools are skipped. It is the fastest way to see the state graph a document will produce, and to read every rendered prompt before spending a token. The [complexity scorer](13-complexity.md) runs in a dry run too.

## Answers from a file: the `scripted` adapter

`scripted` is the odd one out: no network, ever, and no `model:` it actually reads. It answers every model call — a `prompt` effect, a `tool`/`use` effect's `expect: {mode: model}`, an `if`/`while` effect's own `mode: model` condition — from `runtime.adapters.scripted.replies_file` (resolved against the working directory, like any other relative config path; defaults to `scripted-replies.yaml` when unset) — a YAML or JSON mapping from the calling effect's own state path (`prime.review`, `prime.shots.iter_2.describe`) to an ordered list of replies, each either `{text, tokens_sent, tokens_received}` or `{error: {kind, status, message}}` with `kind` one of the named failures the runtime's own retry classification already knows (`timeout`, `connection`, `rate_limited`, `server_error`, `invalid_request`, `unauthorized`, `not_found`, `http`). Replies for one path are consumed in order, covering a retry or an `expect:` re-ask against the same effect; an unmatched call fails naming the path. `electricity/docs/spec/scripted-replies.md` has the full format — electricity's own scripted adapter reads the identical file, so one fixture configures the conformance suite's cases for both engines.

## A step that checks itself: `expect`

**`expect`** is a check run after an attempt otherwise succeeds — the native replacement for the hand-built "did this actually work" `tool` step a model-generation pipeline tends to grow on its own. Either a CEL expression (a bare string is shorthand for `{mode: cel, expr: <string>}`) over this effect's own `value` and `meta` — bound directly, not under `state.` the way every other CEL site in the framework binds — plus `state` for reaching other effects' output the normal way; or `{mode: model, template: ...}`, which asks yes/no the same way a model-mode `if` does, on the run's own adapter/model, spending real tokens recorded at `meta.expect.tokens_sent`/`tokens_received`. A false or unreadable expectation fails the attempt with `expect failed: <expr or template summary>` — `retries` and `on_error` apply exactly as they would for any other failure, and an expect failure is always worth retrying (it carries no status of its own to classify). The outcome always lands at `meta.expect`, pass or fail:

```yaml
- type: tool
  name: ladder_step
  provider: comfyui
  prompt: "{{input.prompt}}"
  model: "{{input.checkpoint}}"
  params: {width: 1024, height: 1024}
  retries: {max_attempts: 3, backoff_ms: 2000}
  expect:
    mode: cel
    expr: "size(value) > 0 && has(meta.raw.outputs)"
```

(`comfyui`'s own `value` is the generated image's path/URL/base64 string, not
an object — `size(value) > 0` is the right shape for it; a tool whose
`value` actually is an object, e.g. an `http` JSON response, checks a field
on it instead.)

(`meta.status_code` is only ever set for an HTTP-family tool — `comfyui` is
a process tool and never has one, so checking it here would always fail,
not skip; `meta.raw` is this tool's own result, ComfyUI's history entry for
the prompt, which carries an `outputs` node once the job actually ran.)

This replaces the `awk`-based `exit 1` guards a video pipeline otherwise writes by hand (`count`/`check8k`-style steps checking a prior tool's output before trusting it): the check is the effect's own `expect:`, not a sibling step, and a failure feeds the same `retries`/`on_error` every other failure does.

## See also

- [Orchestration Reference → `tool`](../orchestration-reference.md#tool) and [`use`](../orchestration-reference.md#use) — `retries`, `expect`.
- [Testing Policy](../testing-policy.md) — how Circuitry tests itself.
