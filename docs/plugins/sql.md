# sql

Runs SQL on a database, and gives you the rows. `kind` says which database it is:

| `kind` | The database | Where it is | The driver |
| --- | --- | --- | --- |
| [`postgres`](#postgres) | Postgres, and CockroachDB | `DATABASE_URL`, or `PGHOST` and the others | `psycopg[binary]` |
| [`sqlite`](#sqlite) | SQLite, a database in one file | `path` | none |
| [`duckdb`](#duckdb) | DuckDB, in one file, or questions about files of other kinds | `path`, or nothing | `duckdb` |
| [`mysql`](#mysql) | MySQL, and MariaDB | `MYSQL_URL`, or `MYSQL_HOST` and the others | `mysql-connector-python` |
| [`mssql`](#mssql) | Microsoft SQL Server | `MSSQL_URL` | `mssql-python` |
| [`clickhouse`](#clickhouse) | ClickHouse | `CLICKHOUSE_URL`, or `CLICKHOUSE_HOST` and the others | `clickhouse-connect` |

Each driver is only loaded by a step that needs it. [How to add a library](../tools.md#how-to-add-a-library) has the command, and `cof info tool:sql` has it for each of them, and for all at once. `cof doctor` says which kinds are ready on your computer, and `cof check` and a run look for what the kinds in the document need before the first step.

```yaml
- type: tool
  name: late_orders
  provider: sql
  params:
    kind: sqlite
    path: shop.db
    sql: "SELECT id, due FROM orders WHERE due < %(day)s"
    params: {day: "2026-05-01"}
    read_only: true
```

`prime.late_orders.value` is then a list with a mapping for each row, such as `[{"id": 7, "due": "2026-04-28"}]`. The step is the same for every kind, but for `kind` and `path`.

Only `cof` runs this tool: electricity doesn't have it yet.

## Parameters

<!-- params: sql -->

| Parameter | Value | Mode | Without it | What it does |
| --- | --- | --- | --- | --- |
| `mode` | text | all | `query` | What to do. One of `query`, `execute` or `transaction`. |
| `kind` | text | all | **an error** | Which database it is. One of `postgres`, `sqlite`, `duckdb`, `mysql`, `mssql` or `clickhouse`. |
| `sql` | text | `query`, `execute` | **an error** | One statement. A value stands in it as `%(name)s`, without quotes, and comes from `params`. |
| `params` | mapping | `query`, `execute` | none | The values for the statement, by name. The database never takes them for SQL. |
| `statements` | list of mappings | `transaction` | **an error** | The statements, each with its `sql` and its `params`. |
| `path` | text | all | **an error** with `kind: sqlite` | The file of the database. `execute` and `transaction` make one that isn't there. Only when `kind` is `sqlite` or `duckdb`. |
| `url` | mapping | all | the usual variable | Another environment variable with the address, for a second database: `{env: SHOP_DB}`. Never the address itself, as it has a password in it. Write the name out: a template, a `{from: ...}` and `params_json` can't set it. Only when `kind` is `postgres`, `mysql`, `mssql` or `clickhouse`. A document from a library, and a plan that a model makes during a run, can't set it. |
| `read_only` | true or false | all | `false` | The step can then change nothing: the database refuses it, and a statement has to begin with a word that asks, such as SELECT. |

`kind: mssql` has no `read_only`, as SQL Server has nothing that makes sure of it. Leave it out, and use a login that may only read (its role is db_datareader).

`kind: clickhouse` has no `mode: transaction`, as ClickHouse has no transactions. Use a step with `mode: execute` for each statement.

<!-- /params -->

## Values

A value has a name, and stands in the statement as `%(name)s`, for every kind of database. It goes to the database beside the statement, and never into its text. Whatever is in it, it stays a value.

So never put a value into the statement with a template (`"... WHERE name = '{{input.name}}'"`). Put the template into `params`:

```yaml
- type: tool
  name: customer
  provider: sql
  params:
    kind: postgres
    sql: "SELECT id, name FROM customers WHERE name LIKE %(name)s"
    params: {name: "{{{input.name}}}%"}
    read_only: true
```

- **No quotes around it.** `'%(name)s'` is an error, as nothing would be filled in there. For `LIKE`, the `%` goes into the value, as above.
- **Not for names.** A value can't be the name of a table or a column. Write those out.
- A `%` anywhere else is a `%`. Where the step has `params`, `%%` is one `%`, too.
- A name that has no value is an error, and a value that isn't in the statement does nothing.
- A mapping or a list goes in as JSON.

## One statement, and one transaction

`sql` is one statement. Several are an error, whatever is in them. For more than one there is `mode: transaction`, with an entry for each:

```yaml
- type: tool
  name: book
  provider: sql
  params:
    kind: sqlite
    path: shop.db
    mode: transaction
    statements:
      - sql: "UPDATE stock SET left_over = left_over - 1 WHERE item = %(item)s"
        params: {item: "{{input.item}}"}
      - sql: "INSERT INTO sales (item) VALUES (%(item)s) RETURNING id"
        params: {item: "{{input.item}}"}
```

If one fails, none of them counts. A step with one statement is a transaction, too. The tool begins and ends it itself, so a statement such as `BEGIN`, `COMMIT`, `ROLLBACK` or `SAVEPOINT` is an error.

## Only reading

With `read_only: true` a step changes nothing. Two things make sure of it:

- The database itself refuses to write: the step gets a connection, or a transaction, that can only read.
- The statement has to begin with a word that asks: `SELECT`, `WITH`, `VALUES`, `TABLE`, `SHOW`, `DESCRIBE`, `DESC` or `EXPLAIN`, and a few more that only one kind has. Anything else is refused before it is sent. Some databases let even a transaction that only reads write a file or start a program (`COPY ... TO PROGRAM` in Postgres).

`mssql` can't promise this, and a step with both is refused.

**What it can't promise:** a `SELECT` can call a function, and a function can do what the login may. In Postgres, `dblink_exec` opens a second connection that can write, and others read files or run programs. If somebody else writes the SQL, a model for instance, give the tool a login that may only read. `read_only` comes on top of that, not in its place.

## Where a server is

The address of a server has a password in it. It comes from the environment only, and never from a document or from your config, as both are saved with a run. [`.env`](../guidebook/11-configuration.md) is a good place.

**A second database** of the same kind has its address in a variable of its own, and the step names that one:

```yaml
params:
  kind: postgres
  url: {env: SHOP_DB}
  sql: "SELECT count(*) AS orders FROM orders"
```

Only the name stands there, written out: a template, a `{from: ...}` or `params_json` can't set it. A document from a library, and a plan that a model makes during a run, can't name another variable at all.

Such a plan can also use only the kinds of database that your document uses itself. With `allow_tools: [sql]` on the step that makes the plan, it can use [every kind](../orchestration-reference.md#generated-documents-and-tools).

What is no secret can also be in your config, for each kind:

```json
{
  "runtime": {
    "plugins": {
      "sql": {
        "mysql": {"host": "db.internal", "database": "shop", "connect_timeout_s": 5}
      }
    }
  }
}
```

| Setting | What it does |
| --- | --- |
| `host`, `port`, `database` | take the place of what the environment says. They are about the first database of a kind, not one that a step names with `url`. |
| `connect_timeout_s` | how long to wait for a connection, in seconds |
| `statement_timeout_ms` | how long one statement may take, in milliseconds. Without it, it is the limit of the step: its `timeout_ms`, or else 5 minutes. |
| `allow_insecure` | `true` lets the password go to another computer without encryption. Without it, such a connection is refused. For this computer (`localhost`, `127.0.0.1`, `::1`) it makes no difference, except with `postgres`. |
| `sslmode` | for `postgres` only, [see there](#postgres) |

`sqlite` and `duckdb` have no settings.

## Results

| `mode` | `value` |
| --- | --- |
| `query` | the rows, each as a mapping by the names of its columns |
| `execute` | how many rows it changed; `-1` where the database doesn't say, as for `CREATE TABLE` |
| `transaction` | a list with the rows of each statement |

`meta.raw.rowcount` and `meta.raw.columns` have the number of rows and the names of the columns. For `transaction` both are lists, with an entry for each statement.

What a database has and JSON doesn't comes as a text:

- a decimal as its exact text (`"19.90"`), so that money is never rounded
- a date or a time in ISO 8601 (`"2026-05-01T09:30:00+00:00"`)
- a UUID as its text, and bytes in hex

The rows of a step may have 10 MB, as JSON text. With more, the step fails, nothing that it wrote counts, and it isn't tried again. `max_output_mb` in `params` changes that, as for [every tool with this limit](../orchestration-reference.md#tool-output-limit). `sqlite`, `duckdb`, `mysql` and `mssql` stop reading there. The drivers of `postgres` and `clickhouse`, and DuckDB before version 2 (the one for Python 3.10), first read all rows into the memory, so for very many of them, put a `LIMIT` into the statement.

Two columns with the same name are one entry in the row, with the value of the last one. Give them names with `AS`.

## Errors

An error of the database fails the step, and `on_error` and `retries` count as for any other tool. `meta.error` begins in one of two ways:

| `meta.error` | `meta.raw.retryable` |
| --- | --- |
| `sql: cannot connect (...).` | `true` |
| `sql query failed: ...`, or `execute`, or `transaction` | `false` |

`meta.raw.sqlstate` is the code that the SQL standard has for the error, where the database gives one. `retryable` is only a word of the tool: `retries` tries again after any error. **A write that isn't safe to do twice can then be done twice**, so give it an `ON CONFLICT`, or a key of its own.

What can never work is an error before anything is sent: a value in quotes, two statements in one `sql`, a `DELETE` with `read_only`. Where the statement is written out in the document, `cof check` says it.

## postgres

The driver is the library [`psycopg[binary]`](../tools.md#how-to-add-a-library).

```bash
export DATABASE_URL="postgresql://ada:...@db.example.com/shop"
```

In place of `DATABASE_URL` you can set `PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD` and `PGDATABASE`, and the other variables that Postgres's own programs read.

- In a password, `@` is written as `%40`, `:` as `%3A`, `/` as `%2F`, `%` as `%25` and `#` as `%23`.
- The connection is always encrypted: `sslmode` is `require`, whatever the address says. For a database on your own computer without encryption, set both `sslmode: disable` and `allow_insecure: true` in `runtime.plugins.sql.postgres`. `verify-full` also checks who the server is.
- A mapping or a list goes in as `jsonb`, and a `jsonb` column comes back as what it is.
- What you have set in `runtime.plugins.postgres` goes on counting, unless `runtime.plugins.sql.postgres` has the same setting (`dbname` is `database` there).
- `VACUUM`, and `CREATE INDEX CONCURRENTLY`, can't run in a transaction, and so not in a step.

`provider: postgres` is [the old name](postgres.md) of this kind.

## sqlite

Nothing to install, and nothing to set: `path` is the file. A path that isn't absolute begins where the run starts, as with [`fs`](../tools.md#fs).

- `execute` and `transaction` make a file that isn't there. `query` doesn't, and neither does a step with `read_only`: for them it is an error.
- Steps with `execute` or `transaction` that write to the same file at the same time wait for each other, and for the steps that still read it. An `INSERT ... RETURNING` in `mode: query` doesn't: it fails if another step has the file. Write it as a `transaction`, which gives its rows, too.
- `read_only` also takes a `PRAGMA` that only asks, such as `PRAGMA table_info(orders)`.
- SQLite has no type for times and decimals. They go in as texts, as its own functions write them.
- It only looks at a `REFERENCES` where `PRAGMA foreign_keys` is on. It can't be switched on in a transaction, and so not in a step.

## duckdb

The driver is the library [`duckdb`](../tools.md#how-to-add-a-library).

`path` is the file of the database. Without `path`, DuckDB works in memory, for a question about files of other kinds:

```yaml
- type: tool
  name: by_country
  provider: sql
  params:
    kind: duckdb
    sql: "SELECT country, sum(amount) AS total FROM 'orders/*.csv' GROUP BY country ORDER BY total DESC"
    read_only: true
```

- What is made in memory is gone when the step has ended.
- Its SQL can read and write any file, and read from the web. For a document that isn't yours you are asked about all of that, with `read_only` as well.
- `read_only` also takes `FROM ...` and `SUMMARIZE ...`. It refuses `EXPLAIN ANALYZE`, which runs what it explains, and anywhere in the statement `COPY`, which writes a file, and the functions that run a text as SQL (`query(...)`) or write a log.
- DuckDB gets its own extensions by itself, such as `httpfs`, `excel` or `spatial`. Those of others are switched off, as an extension is a program.
- Steps of a run that use the same file take turns. A file that another program has open can't be opened.

## mysql

The driver is the library [`mysql-connector-python`](../tools.md#how-to-add-a-library).

```bash
export MYSQL_URL="mysql://ada:...@db.example.com/shop"
```

For MariaDB, too. In place of `MYSQL_URL` you can set `MYSQL_HOST`, `MYSQL_PORT`, `MYSQL_USER`, `MYSQL_PASSWORD` and `MYSQL_DATABASE`. The URL can also have `ssl_ca`, `ssl_cert`, `ssl_key`, `ssl_verify_cert`, `ssl_verify_identity` and `unix_socket` after a `?`.

- **MySQL ends a transaction by itself** before and after a `CREATE TABLE`, `ALTER TABLE`, `DROP TABLE` or `TRUNCATE`. In a `transaction`, what was done up to there counts, even if a later statement fails.
- A `CALL` can give several results. The rows are those of the first one. An error in any of them fails the step.
- A `JSON` column of MySQL comes back as what it is. MariaDB has no such type, and gives the text.
- `TRUE` is `1`, and `FALSE` is `0`.
- A comment that begins with `/*!` is an error, as one version runs what is in it and another doesn't.
- A `TIME` below zero comes without its sign, as the driver loses it. Ask for `CAST(t AS CHAR)` if you have such times.
- With `read_only`, `INTO OUTFILE`, `INTO DUMPFILE` and `EXPLAIN ANALYZE` are refused, too.

## mssql

The driver is the library [`mssql-python`](../tools.md#how-to-add-a-library).

```bash
export MSSQL_URL="mssql://ada:...@db.example.com/shop"
```

The driver brings Microsoft's ODBC driver along. On a small Linux, such as a container, that one needs three libraries: `apt-get install libltdl7 libkrb5-3 libgssapi-krb5-2` on Debian and Ubuntu. `MSSQL_URL` can also be in Microsoft's own form, `Server=db.example.com,1433;Database=shop;UID=ada;PWD=...;`.

- **There is no `read_only`**, as SQL Server has nothing that makes sure of it. Use a login that may only read (its role is `db_datareader`).
- **One `sql` can hold several statements there.** SQL Server needs nothing between them, so the tool can't count them: `SELECT 1 DROP TABLE orders` is two. It refuses a `;` between two, and `COMMIT`, `ROLLBACK`, `BEGIN TRANSACTION` and `SAVE TRANSACTION` anywhere in the text. A column with such a name goes into brackets: `[commit]`. An error in any of them fails the step, and nothing of it counts. The rows are those of the first one that gives any, so a procedure can write first and then give you what it has written. With `execute`, the number is that of the first one.
- A certificate that the server has made itself is refused. `TrustServerCertificate=yes` in the address, or after the `?` of a URL, accepts it.
- To get JSON out of a table, `FOR JSON` gives it as a text.

## clickhouse

The driver is the library [`clickhouse-connect`](../tools.md#how-to-add-a-library).

```bash
export CLICKHOUSE_URL="https://ada:...@db.example.com:8443/shop"
```

In place of `CLICKHOUSE_URL` you can set `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_PASSWORD` and `CLICKHOUSE_DATABASE`. It is the address of its HTTP interface. Without encryption that only works for a server on this computer.

- **There is no `mode: transaction`**, as ClickHouse has no transactions. Use a step for each statement.
- `execute` only knows how many rows an `INSERT` has written. For anything else its `value` is `-1`.
- A value has a type for the server, which follows from what it is: a whole number is an `Int64`, a text a `String`. A text works for a date or a decimal, too.
- A `FORMAT` at the end of a statement is an error: the tool asks for its own.

## Trying it against real servers

The tests for every kind are in `tests/plugins/test_sql_kinds.py`. `sqlite` and `duckdb` run with all the others; a server runs where its address is set:

```bash
docker run --rm -d -p 127.0.0.1:55432:5432 -e POSTGRES_PASSWORD=pw postgres:16
export CIRCUITRY_RUN_INTEGRATION=1
export DATABASE_URL=postgresql://postgres:pw@127.0.0.1:55432/postgres
pytest -m integration tests/plugins/test_sql_kinds.py
```

In CI, `.github/workflows/sql-tool-integration.yml` does it with all of them.
