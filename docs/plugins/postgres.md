# postgres

Parameter-bound SQL and transactions against Postgres from an orchestration:
`query`, `execute`, and a multi-statement `transaction`.

```bash
pip install "psycopg[binary]"
```

Not `circuitry-cof[postgres]` — that extra installs `psycopg2-binary` for the
unrelated `postgres` *runtime* plugin (below), not this tool plugin's driver.

## When to use

An orchestration step that reads or writes its own Postgres tables — a
book's state, an append-only journal, a heartbeat row, a record of a
decision — anywhere a later effect (or a later run) needs a real query, not
just whole-run storage.

This is a **tool plugin** (an LLM-callable effect), not a persistence
runtime plugin. Two other, unrelated things in Circuitry also say
"postgres":

- `runtime.persistence.backend: postgres` — whole-run state snapshots
  (`circuitry.core.store.postgres.PostgresStatePersistence`); see
  [Postgres Persistence](../postgres-persistence.md).
- the `postgres` **runtime** plugin — per-run/per-effect observability
  records (`circuitry.runtime_plugins.postgres`); see the
  [Runtime Plugin Catalog](../runtime-plugins.md).

Neither lets a document query a table of its own. This plugin is the one
that does.

electricity does not run this plugin yet (no M2 milestone work has reached
it); a document using `provider: postgres` runs under `cof` only.

## Configuration

Non-secret connection settings live under `runtime.plugins.postgres`:

```json
{
  "runtime": {
    "plugins": {
      "postgres": {
        "host": "db.internal",
        "port": 5432,
        "dbname": "wheeld",
        "sslmode": "require"
      }
    }
  }
}
```

| Key | Default | Meaning |
| --- | --- | --- |
| `host` | — (env/libpq decides) | overrides whatever `DATABASE_URL` or the libpq env vars would otherwise pick |
| `port` | — (env/libpq decides) | same |
| `dbname` | — (env/libpq decides) | same |
| `sslmode` | `require` | always passed explicitly to the driver — overrides a `DATABASE_URL`'s own `sslmode`, default included |
| `connect_timeout_s` | — | libpq connect timeout, in seconds |
| `statement_timeout_ms` | — | server-side `statement_timeout`, in milliseconds |

`disable`, `allow`, and `prefer` need an explicit `allow_insecure: true`
(the same guard `PostgresStatePersistence` applies to
`runtime.persistence.sslmode`) — without it, `cof` refuses to build the
plugin at all.

Every key is optional. With none set, the driver connects however
`DATABASE_URL` or the plain libpq env vars (`PGHOST`/`PGPORT`/`PGDATABASE`/
...) say, under `sslmode=require`.

## Credentials

Credentials are read from the **environment only** — never from config or
params, so they cannot reach `runtime.effective_settings`, `--out` state,
`last-run.json`, or a persistence backend:

- `DATABASE_URL` — a full libpq connection URI, or
- the standard libpq variables — `PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD`,
  `PGDATABASE`, ... — exactly as `psycopg.connect()` already resolves them
  with no arguments at all.

`host`/`port`/`dbname`/`sslmode` from `runtime.plugins.postgres`, when set,
override whatever either source would otherwise supply; a key left unset
leaves that source's own value alone. Nothing this plugin's config accepts
can carry a password.

## Params

<!-- params: postgres -->

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query` | What to do. One of `query`, `execute` or `transaction`. |
| `sql` | text | `query`, `execute` | **an error** | The statement. A value stands in it as `%(name)s`, and comes from `params`. |
| `params` | mapping | `query`, `execute` | none | The values for the statement, by name. The database never takes them for SQL. |
| `statements` | list of mappings | `transaction` | **an error** | The statements, each with its `sql` and its `params`. |
| `read_only` | true or false | all | `false` | The database then refuses to change anything. |

<!-- /params -->

The SQL names its values as `%(name)s`. A value that is a `dict` or a `list`
binds as `jsonb`. A `transaction` runs all of its statements or none.

Values are never interpolated into the SQL text — always bound.

Every mode runs inside one explicit transaction, including a lone
`query`/`execute` call: `read_only` only actually takes effect inside an
explicit transaction block, not Postgres's own implicit per-statement one.

## Results

- `value` — a list of row dicts (`query`), a row count (`execute`), or a
  list of per-statement row-dict lists (`transaction`)
- `meta.raw.rowcount` / `meta.raw.columns` — scalar for `query`/`execute`,
  one entry per statement for `transaction`

Values are JSON-safe:

- `jsonb` columns become plain objects/arrays.
- Timestamps, dates, and times become ISO-8601 strings.
- `numeric`/`decimal` columns become their **exact decimal string** — never
  a `float`, which would round (money must not round).
- `uuid` becomes its string form; `bytea` becomes a hex string.

## Examples

```yaml
- type: tool
  name: record_decision
  provider: postgres
  params:
    mode: execute
    sql: |
      INSERT INTO decisions (run_id, book, action, payload)
      VALUES (%(run_id)s, %(book)s, %(action)s, %(payload)s)
      ON CONFLICT (run_id) DO UPDATE SET payload = EXCLUDED.payload
    params:
      run_id: "{{input.run_id}}"
      book: trend
      action: buy
      payload: {size: 1, reason: "vt-sma50 armed"}

- type: tool
  name: book_and_journal
  provider: postgres
  params:
    mode: transaction
    statements:
      - sql: |
          INSERT INTO book_state (book, state) VALUES (%(book)s, %(state)s)
          ON CONFLICT (book) DO UPDATE SET state = EXCLUDED.state
        params: {book: trend, state: {position: "flat"}}
      - sql: "INSERT INTO journal (book, event) VALUES (%(book)s, %(event)s)"
        params: {book: trend, event: "armed"}
```

## Readiness

`cof doctor` reports this plugin's `check()`, which surfaces:

- `library:psycopg` — driver not installed
- `host:<host>:<port>` — the configured (or default) endpoint is not
  accepting connections

It probes the same endpoint `execute()` would connect to — `host`/`port`
from config, else `DATABASE_URL`, else `PGHOST`/`PGPORT`, else
`localhost:5432` (a Unix-socket host is not TCP-probed; a multi-host
`DATABASE_URL` probes only its first host).

`check()` does not probe credentials — a valid, passwordless connection
(peer auth, a `.pgpass` file, a connection-pooler default) is not an error
here, so nothing requires `DATABASE_URL`/`PGPASSWORD` to be set.

## Errors

Any database error fails the effect (`ok: false`) rather than raising:

| Phase | `meta.error` shape | `meta.raw.retryable` |
| --- | --- | --- |
| connecting | `postgres: cannot connect (...).` | `true` |
| a statement, or the transaction commit | `postgres {mode} failed: ...` | `false` |

`meta.raw.sqlstate` carries the driver's own `SQLSTATE` for a statement
failure (`None` for a connection failure, which never reaches one). A
`transaction` rolls back entirely on any statement's failure — nothing
from an earlier statement in the same call is kept.

`retryable` is this plugin's own classification, not a retry Circuitry
applies automatically from it: a tool's `retries:` retries any failure
regardless of provider. Because of that, **a `retries:` on a
non-idempotent write can apply it twice** — give a write an `ON CONFLICT`
clause or a natural key before relying on `retries:` for it.

## Running the integration tests

```bash
docker run --rm -p 55432:5432 -e POSTGRES_PASSWORD=postgres postgres:16

export CIRCUITRY_RUN_INTEGRATION=1
export PGHOST=127.0.0.1 PGPORT=55432 PGUSER=postgres PGPASSWORD=postgres PGDATABASE=postgres
pytest -m integration tests/integration/test_postgres_tool_integration.py
```

In CI this runs against a pinned Postgres 16 service container
(`.github/workflows/postgres-tool-integration.yml`) — a sibling of
[Postgres Persistence](../postgres-persistence.md)'s own integration
workflow, kept separate because the two exercise unrelated code
(`plugins/postgres.py` vs `core/store/postgres.py`).
