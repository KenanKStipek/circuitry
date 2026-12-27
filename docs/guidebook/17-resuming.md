# Keeping and resuming runs

A run can be stored when it ends, and one that stopped early can go on from there. This chapter shows both: a backend that keeps the state of every run, and `cof run --resume`, which skips what is already done.

## Keeping every run

`runtime.persistence` selects a backend that stores each run's final state and rehydrates it for the next:

```json
{
  "runtime": {
    "persistence": {
      "enabled": true,
      "backend": "sqlite",
      "db_path": ".circuitry/runs.db"
    }
  }
}
```

| `backend` | Required | Notes |
| --- | --- | --- |
| `jsonl-file` | `path` | one record per run, appended; stdlib; stays greppable |
| `sqlite` | `db_path` (or `path`) | stdlib; `table` defaults to `circuitry_runs` |
| `postgres` | `dsn` | `pip install psycopg[binary]`; `sslmode` should be `require` or stronger |
| `mongodb` | `uri` | `pip install circuitry-cof[mongodb]`; `database` / `collection` |

With a backend configured, a run loads the last persisted state for the orchestration before it starts (`runtime.persistence.loaded_from_persistence: true`) and saves its own at the end. A backend that cannot be reached fails the run with an actionable error and records `runtime.persistence.status`. Credential-bearing values — a DSN's password, a Mongo URI's `user:pass@` — are redacted everywhere state is serialized; only the driver sees them. A [profile](11-configuration.md) can select a backend per run, and `--out` remains what it always was: a one-shot dump of the final state to a file, orthogonal to and combinable with any backend.

[Postgres Persistence](../postgres-persistence.md) has the production notes.

## Going on where a run stopped: `--resume`

Persistence seeds a run's *starting* state; it does not skip anything —
every effect reruns regardless of what a prior attempt already finished.
`cof run --resume last` (or `--resume <run-id>`, or `--state <file>
--resume <anything>`) is the opt-in that does skip: it continues an
interrupted or failed run of the same document, reusing every effect whose
node already finished without error (`meta.completed_at` set, no
`meta.error`) and rerunning only the first unfinished/failed one and
everything after it. A named loop in chain flow resumes at its first
unfinished pass, keeping the finished `iter_<N>` passes and continuing that
pass at its first unfinished body effect; an unfinished named `if` whose
condition picks the same branch again continues inside that branch; and
with `runtime.state.record_children: true` an unfinished `use` continues
inside its child the same way — see [Resuming a
Run](../orchestration-reference.md#resuming-a-run-cof-run---resume) in the
reference for the full skip/rerun rule, the three state sources (`--state`,
`--resume last`, `--resume <run-id>` via the persistence
backend above), and the content-hash/inputs safety checks.

This matters most for long runs: a frame-by-frame video loop that crashes — or
is killed outright (Ctrl-C/SIGTERM/SIGHUP, exiting 130/143/129) — at frame 250
doesn't lose the 249 frames it already rendered. `cof run frames.yml --state
run.json --resume x` picks up at frame 250, and the adapter/tool calls for
frames 0–249 never happen again.

A `-e` value that differs from the run being resumed can still
change its outcome: a finished `use` whose inputs, resolved against the
resumed run's own inputs, no longer match what it ran with reruns — and so
does everything after it in the same chain — instead of being skipped
like any other finished effect. The resume then warns once, naming each
changed input, and says every other finished effect still keeps its saved
result.

`electricity run` has the same `--state <file> --resume <anything>`,
`--resume last`, `--force` and `--last` flags, applying the same
skip/rerun rule — a state file either engine wrote resumes on the other,
with the same result, and `--last`/`--resume last` read the same stash
either engine wrote. The stash also records the working directory the run
used, so a bare `--last` replayed from elsewhere still finds a relative
orchestration/`--config`/`--state` path. A bare run-id (the lookup in a
persistence backend) still isn't supported on electricity, and `--resume`
given without `--state <file>` or `--resume last` refuses the same way
cof's own safety checks do — before anything runs, writing no state,
exit 1.

Continuing where a run stopped is wrong for a scope whose first effects start
something its `finally:` stops — a server, a lock, a migration. The stopped
run's `finally:` has already stopped it, so a resumed run that reuses the
starting effect would work against nothing. Mark such a `dynamic` (or `use`)
`resume: restart`: if it did not finish, `--resume` runs it from its first
effect in a fresh state, `finally:` as usual at its end; if it finished, it
is skipped like any other finished effect. The default, `resume: continue`,
is the behaviour above.

```yaml
- type: dynamic
  name: with_web
  resume: restart
  effects:
    - type: tool
      name: start_web
      provider: service
      params:
        action: start
        name: web
        command: [python3, -m, http.server, "8000", --bind, 127.0.0.1]
        ports: [8000]
        ready: "http://127.0.0.1:8000/"
    - type: tool
      name: page
      provider: http
      params: {url: "http://127.0.0.1:8000/"}
  finally:
    - type: tool
      name: stop_web
      provider: service
      params: {action: stop, name: web}
```

## See also

- [Orchestration Reference → Resuming a Run](../orchestration-reference.md#resuming-a-run-cof-run---resume).
- [Postgres Persistence](../postgres-persistence.md) · [Named Profiles](../profiles.md).
