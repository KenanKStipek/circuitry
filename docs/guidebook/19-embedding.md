# Embedding

A document can run inside something else: your own program, a chat with Claude, or a service that others call. This chapter shows the Python SDK, the MCP server and the REST trigger. [Trust](12-trust.md) says what a document may do, and the [threat model](../threat-model.md#9-capability-consent-for-a-document-that-is-not-the-users-own) how each of them keeps to it.

## The SDK

The SDK is how an agent runs inside another program. A webhook handler for new issues, say, triages each one as it arrives:

```python
from circuitry import run_orchestration

def on_issue_opened(issue: dict) -> str:        # your webhook handler calls this
    result = run_orchestration(
        orchestration_path="triage.yml",
        state={"issue": issue["title"] + "\n\n" + issue["body"]},
        live_state_path="triage.live.json",
    )
    print(result.ok)                            # True / False
    print(result.state["runtime"]["effective_settings"]["sources"])
    return result.state["prime"]["reply"]["value"]
```

`run_orchestration` reuses the CLI runtime path deliberately, so behaviour is identical across interfaces. `state` is wrapped under `input` for you. `dry_run=True` does what `--dry-run` does; `validate_only=True` runs the same checks `cof check` runs by default — structural check, compile, preflight — and stops there: `ok` is `False` for any document `cof check` rejects, never `True` before those checks have run. `out_path` writes the state; `raise_on_error=True` (the default) raises `CircuitryExecutionError` — which carries the failed `RunResult` as `.result`, so the partial state is never lost — and `False` returns the result with `ok` false instead.

The `adapter=` parameter is the seam: pass an already-constructed object implementing the `Adapter` protocol (`generate(model=, prompt=, timeout_seconds=)`) and the run uses it instead of the one config resolves, with preflight skipped. It is how a host supplies its own model transport, and how a test scripts one.

The rest of the public surface: `validate_orchestration(orchestration_path=)` returns `{ok, errors, warnings}`; `inspect_orchestration` returns static metadata; `inspect_divergence_paths(state=)` walks a finished state and returns every errored node in path order; `run_shared_orchestration` runs a shared-library asset by id and version; `circuitry.adapters.build_adapter` constructs an adapter from config. [API Reference](../api-reference.md) and [Stability](../stability.md) say what is public and how it is versioned.

An embedded caller gets the same two per-effect events a runtime plugin gets (`on_effect_start` / `on_effect_complete`, see [Watching a run](16-watching.md#a-record-of-all-runs)) by writing one: `run_orchestration` composes every configured runtime plugin's hooks on every run, so a plugin is the public way to observe effects from Python, not a `run_orchestration` keyword.

## The MCP server: a Claude session as the model

`circuitry-mcp` (also `cof mcp`) is an MCP server that lets a Claude Code or Claude Desktop chat *drive* an orchestration — with the host session as the LLM. Each `prompt` effect pauses the run and hands the rendered prompt to the assistant; the assistant's reply becomes the effect's value; tool effects still execute server-side.

```json
{
  "mcpServers": {
    "circuitry": {"command": "circuitry-mcp"}
  }
}
```

The tool loop: `list_orchestrations()` → `run_orchestration(orchestration, initial_state)` returns `{run_id, status, pending_prompts, state}` → for each entry in `pending_prompts`, `submit_response(run_id, prompt_id, response)` → repeat until `status` is `completed`, `failed`, or `cancelled`. `pending_prompts` is always a list: length one for a sequential run, length *N* for a `flow: tree` or a parallel loop — parallel branches simply arrive together, and submission order does not matter. Both `run_orchestration`'s initial snapshot and the one `submit_response` returns are settled on a real signal, not a fixed debounce window: a `flow: tree`/parallel-loop dispatch tells the run manager exactly how many branches to expect before any of them start, and a `submit_response` call waits specifically for the prompt it just answered to leave `pending_prompts`, so a slow-to-schedule worker thread can never show up as an empty, partial, or stale snapshot. `get_run_state(run_id)` snapshots mid-run; `cancel_run(run_id)` wakes every blocked branch. `validate_orchestration(path)` is there too, and resolves the same host config `run_orchestration` would use for the same document, so "valid" here reliably predicts "runnable" instead of skipping the allowlist/preflight checks a real run applies. Every MCP run supplies its own adapter (the host session as the LLM), so preflight skips only the adapter-reachability check for it — tool and library-ref preflight still run.

Underneath is the `host_claude` adapter, which is why the plain `cof run` is unchanged and the MCP server is a strict addition. The bundled `/cof` slash command (`.claude/commands/cof.md`) teaches the loop to a Claude Code session; a project `.mcp.json` registers the server.

## REST and scheduling

`circuitry.service` carries a minimal REST trigger — `POST /v1/triggers/run` with a `state` payload — and a scheduler, both calling the same runtime. They are building blocks for embedding rather than a deployment; a service that needs them wires them into its own HTTP stack. `RestTriggerService(auth_token=...)` requires a bearer token by default; the embedder must pass `allow_unauthenticated=True` explicitly to run without one, so there is no accidental open trigger from an unset env var. Every request's `orchestration_path` (and `out_path`, if given) is resolved and must stay inside `orchestration_root` (the service's working directory at construction, or an explicit path) — a request naming a path outside it is refused before anything runs. `config=`, left unset, is resolved the same way `cof run` would resolve one for a document under `orchestration_root` — global config, then a trusted project config discovered there, then environment variables — rather than a bare, allowlist-open `CircuitryConfig()`; an embedder that passes an explicit `config` has that win.

## Anti-patterns

**Reaching into `runtime.*` keys that are not documented as public.** [Stability](../stability.md) names the state paths you can rely on.

**Driving the MCP loop one prompt at a time when `pending_prompts` has three.** They are parallel branches; answer them all, in any order.

## See also

- [API Reference](../api-reference.md) · [Stability & Versioning](../stability.md).
- [`.claude/commands/cof.md`](../../.claude/commands/cof.md) — the MCP tool loop, as a slash command.
