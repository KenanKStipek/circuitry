# surrealdb

Reads and writes SurrealDB from an orchestration: raw SurrealQL plus the four
record operations (`select`, `create`, `upsert`, `delete`).

It needs the library `surrealdb`: [how to add a library](../tools.md#how-to-add-a-library).

## When to use

Multi-model (document / graph / relational) persistence inside an
orchestration — writing structured results a later effect (or a later run)
reads back, or querying an existing SurrealDB with SurrealQL.

This is a **tool plugin** (an LLM-callable effect), not a persistence runtime
plugin. It does not store run state; see [plugins.md](../plugins.md) for that.

## Configuration

Non-secret connection settings live under `runtime.plugins.surrealdb` in your
config file:

```json
{
  "runtime": {
    "plugins": {
      "surrealdb": {
        "url": "ws://localhost:8000/rpc",
        "namespace": "app",
        "database": "main"
      }
    }
  }
}
```

| Key | Default | Meaning |
| --- | --- | --- |
| `url` | `ws://localhost:8000/rpc` | RPC endpoint (`ws://`, `wss://`, `http://`, `https://`) |
| `namespace` | — | bound with `USE` after signin; required |
| `database` | — | bound with `USE` after signin; required |

`namespace` and `database` can be overridden per effect via params.

For a NAMESPACE- or DATABASE-scoped user, `namespace` (and `database`, for a
DATABASE-scoped user) **must** match the scope the user was defined with —
see [Credentials](#credentials).

## Credentials

Credentials are read from the **environment only** — never from config, so they
cannot reach `runtime.effective_settings`, `--out` state, `last-run.json`, or a
persistence backend:

- `SURREAL_USER` + `SURREAL_PASS` — signin as a ROOT, NAMESPACE-scoped, or
  DATABASE-scoped user, or
- `SURREAL_TOKEN` — a pre-issued JWT (takes precedence when set).

Scoped users (`DEFINE USER ... ON NAMESPACE` / `ON DATABASE`) are fully
supported — least-privilege scoped users are the recommended setup, not just
ROOT. SurrealDB's `signin()` has no fallback across auth levels server-side,
so this plugin tries the most specific scope first: `namespace` + `database`,
then `namespace` alone, then a bare payload, stopping at the first one the
server accepts. This means a DATABASE-scoped user authenticates correctly as
long as the configured `namespace`/`database` (below) match the user's scope,
a NAMESPACE-scoped user works the same way, and ROOT users keep working via
the bare-payload fallback.

## Params

<!-- params: surrealdb -->

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query` | What to do. One of `query`, `select`, `create`, `upsert` or `delete`. |
| `query` | text | `query` | **an error** | The statements, in SurrealQL. |
| `params` | mapping | `query` | none | The values for the variables in the statements (`$name`). |
| `target` | text | `select`, `create`, `upsert`, `delete` | see below | What to work on: a table (`person`), a record (`person:ann`), or a range (`person:1..10`). |
| `table` | text | `select`, `create` | see below | The table. Another name for `target`. |
| `record` | text | `select`, `upsert`, `delete` | see below | The record. Another name for `target`. |
| `data` | mapping | `create`, `upsert` | **an error** | What to write in the record. |
| `namespace` | text | all | the one in your config; without one, it is needed | Which namespace. |
| `database` | text | all | the one in your config; without one, it is needed | Which database. |

In `select`, `target`, `record` or `table` has to be there. They are names for the same thing, and the first one that is there counts.

In `create`, `table` or `target` has to be there. They are names for the same thing, and the first one that is there counts.

In `upsert` and `delete`, `record` or `target` has to be there. They are names for the same thing, and the first one that is there counts.

<!-- /params -->

`query` takes one statement or several; a failing statement raises, whichever
one it is — see [Errors](#errors).

Values are coerced to JSON-safe types (record ids and datetimes become strings)
so results survive serialization into run state.

`data` is plain `params:` YAML, so it works well for a shape known upfront.
For a `data` object assembled at runtime (e.g. a prior step produced a JSON
object rather than individual scalar fields), use `params_json:` instead —
see [`params_json`](../orchestration-reference.md#params_json) in the
orchestration reference.

## Examples

Runnable end-to-end: `cof run learn/surrealdb_roundtrip -e name=Ada -e score=10`
creates a record, selects it back, and asserts the two agree (see
`src/circuitry/curation/learn/surrealdb_roundtrip.yml`).

```yaml
- type: tool
  name: save_person
  provider: surrealdb
  params:
    mode: create
    table: person
    data:
      name: "{{input.name}}"
      score: 10

- type: tool
  name: top_people
  provider: surrealdb
  params:
    mode: query
    query: "SELECT name FROM person WHERE score > $floor ORDER BY score DESC"
    params:
      floor: 5
```

## Readiness

`cof doctor` reports this plugin's `check()`, which surfaces:

- `library:surrealdb` — SDK not installed
- `env:SURREAL_USER` / `env:SURREAL_PASS` — no credentials in the environment
  (satisfied by `SURREAL_TOKEN` alone)
- `host:<url>` — the configured endpoint is not accepting connections

## Errors

Failures map to actionable messages and mark the run `ok=False`:

| Condition | Message shape |
| --- | --- |
| server unreachable | `surrealdb: cannot connect to <url> (...). Is the server running ...` |
| request timed out | `surrealdb: <url> timed out (...)` |
| bad credentials | `surrealdb: authentication rejected by <url> (...)` |
| wrong namespace/database | `surrealdb: USE <ns> <db> failed (...)` |
| SurrealQL error | `surrealdb <mode> failed: <the server's own message>` |

A `query` mode call with more than one SurrealQL statement raises on the
first one that fails, in statement order — the same statement, and the
server's own message verbatim, no matter which `surrealdb` SDK major is
installed. On success `query`'s value is the first statement's own result.

The SDK's own request timeout is disabled, so a slow query is given as long
as it needs rather than failing partway through; if the underlying transport
times out anyway, that is reported as "timed out", never as "cannot connect".

## Running the integration tests

```bash
docker run --rm -p 8000:8000 surrealdb/surrealdb:v4.0.1 start --user root --pass root

export CIRCUITRY_RUN_INTEGRATION=1
export SURREAL_URL=ws://localhost:8000/rpc
export SURREAL_USER=root SURREAL_PASS=root
pytest -m integration tests/integration/test_surrealdb_integration.py
```

In CI the same suite runs against a pinned SurrealDB container, once per
SurrealDB SDK major version the `surrealdb` extra supports
(`.github/workflows/surrealdb-integration.yml`). GitHub `services:` entries
cannot pass a command, and the SurrealDB image needs `start ...`, so the
container is launched as a step:

```yaml
  surrealdb-integration:
    runs-on: ubuntu-latest
    strategy:
      fail-fast: false
      matrix:
        surrealdb-sdk: ["surrealdb>=2,<3", "surrealdb>=3,<4"]
    steps:
      - uses: actions/checkout@v4
      - uses: actions/setup-python@v5
        with:
          python-version: "3.11"

      - name: Start SurrealDB
        run: |
          docker run -d --name surrealdb -p 8000:8000 surrealdb/surrealdb:v4.0.1 \
            start --user root --pass root --bind 0.0.0.0:8000
          for _ in $(seq 1 30); do
            curl -sf http://localhost:8000/health && break
            sleep 1
          done

      - name: Install dependencies
        run: |
          pip install -e ".[tools,surrealdb]"
          pip install -r requirements-dev.txt
          pip install "${{ matrix.surrealdb-sdk }}"

      - name: Run SurrealDB integration tests
        env:
          CIRCUITRY_RUN_INTEGRATION: "1"
          SURREAL_URL: ws://localhost:8000/rpc
          SURREAL_USER: root
          SURREAL_PASS: root
        run: pytest -m integration tests/integration/test_surrealdb_integration.py
```
