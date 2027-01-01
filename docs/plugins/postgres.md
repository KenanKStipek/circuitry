# postgres

This is the old name of [`sql`](sql.md) with `kind: postgres`. It goes on working, with the same parameters and the same settings. `cof check` says at each step what to write instead, and a run says it once:

```yaml
- type: tool
  name: late_orders
  provider: sql          # was: postgres
  params:
    kind: postgres       # new
    sql: "SELECT id, due FROM orders WHERE due < %(day)s"
    params: {day: "2026-05-01"}
    read_only: true
```

`cof check --json` has this change as a `fix`, and an editor can make it for you.

[The page of `sql`](sql.md) says how values, transactions, `read_only` and the address work. What is different under the old name:

| | `provider: postgres` | `provider: sql`, `kind: postgres` |
| --- | --- | --- |
| a `%` that is only a sign, as in `LIKE 'a%'` | has to be written `%%` | is a `%` |
| `%%` in a step without `params` | is one `%` | stays as it is |
| how long a statement may take | as long as it wants, without `statement_timeout_ms` | as long as the step, without `statement_timeout_ms` |
| how much the rows may have | as much as they want | [10 MB](sql.md#results), without `max_output_mb` |
| a second database | no | `url: {env: SHOP_DB}` |
| an error begins with | `postgres:` | `sql:` |

`cof check` offers no `fix` where a statement has a `%%` in it, or a name that ends in `b` or `t` (`%(name)b`): look at those yourself.

## Parameters

<!-- params: postgres -->

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query` | What to do. One of `query`, `execute` or `transaction`. |
| `sql` | text | `query`, `execute` | **an error** | One statement. A value stands in it as `%(name)s`, and comes from `params`. |
| `params` | mapping | `query`, `execute` | none | The values for the statement, by name. The database never takes them for SQL. |
| `statements` | list of mappings | `transaction` | **an error** | The statements, each with its `sql` and its `params`. |
| `read_only` | true or false | all | `false` | The step can then change nothing: the database refuses it, and a statement has to begin with a word that asks, such as SELECT. |

<!-- /params -->

## Settings

They are in `runtime.plugins.postgres`, and all of them count for `kind: postgres`, too:

| Key | Default | Meaning |
| --- | --- | --- |
| `host`, `port`, `dbname` | what the environment says | take the place of it |
| `sslmode` | `require` | always counts, also over the one in `DATABASE_URL`. `disable`, `allow` and `prefer` need `allow_insecure: true` beside them. |
| `connect_timeout_s` | none | how long to wait for a connection, in seconds |
| `statement_timeout_ms` | none | how long a statement may take, in milliseconds |

The login comes from the environment only: `DATABASE_URL`, or `PGHOST`, `PGUSER`, `PGPASSWORD`, `PGDATABASE` and the others.

## Other things with this name

Two more things in Circuitry are called `postgres`, and neither lets a step ask a table anything: `runtime.persistence` with `backend: postgres` [saves the state of a run](../postgres-persistence.md), and the runtime plugin `postgres` [writes every run down](../runtime-plugins.md).
