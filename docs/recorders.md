# Recorders

A **recorder** writes down what your runs do: into a file, a database, a bucket, or a service that you already use to watch your programs. A **tool** is something else: it is what a step of a document uses. A document doesn't call a recorder, and a recorder changes nothing in a run.

- [Try it](#try-it)
- [How to set it](#how-to-set-it)
- [Which one to choose](#which-one-to-choose)
- [Every recorder](#every-recorder)
- [What is in the tables](#what-is-in-the-tables)
- [What becomes of a report](#what-becomes-of-a-report)
- [The old form](runtime-plugins.md), with `plugins`, and [a recorder of your own](plugins.md)

## Try it

This needs nothing to be installed. Save it as `config.json`:

```json
{"runtime": {"record_to": ["jsonl", {"kind": "sqlite", "path": "runs.db"}]}}
```

Run something with it:

```sh
cof run learn/hello --config config.json
```

`circuitry-runs.jsonl` now has a line for each thing that happened, and `runs.db` has the same run in tables:

```sh
sqlite3 runs.db "SELECT started_at, status, orchestration_path FROM runs"
```

To have that for all your runs, put `record_to` into your own config, `~/.config/circuitry/config.json`.

## How to set it

`runtime.record_to` is a list. An entry is a kind, such as `"jsonl"`, or a mapping with `kind` and its settings beside it. The kind can be there twice, and then you have two recorders, each with its own settings:

```json
{
  "runtime": {
    "secrets": {"runs_db": {"env": "RUNS_DB_URL"}},
    "record_to": [
      {"kind": "jsonl", "path": "all.jsonl"},
      {"kind": "jsonl", "path": "short.jsonl", "include_effects": false},
      {"kind": "postgres", "url": {"secret": "runs_db"}}
    ]
  }
}
```

- **Where a value comes from.** What stands in the entry counts first. If it isn't there, the environment variable counts, and then the default. Where an address in the entry has a login, such as `https://user:password@host:9200`, the variables with a user, a password or a key don't count: they are for another server.
- **Passwords and keys.** Any setting can be `{"secret": "<name>"}`, with the secret defined under [`runtime.secrets`](orchestration-reference.md#secrets-in-http-headers-and-a-subprocess-tools-env). An address with a password in plain text works, with a warning. No message, no log and no state of a run has the password in it. In an address, `@` in a password is written as `%40`, and `/` as `%2F`.
- **Who may set it.** Your config, and a document that you run by its path. Its list is in place of the one in the config, and `cof` says so: `Applied host settings from my.yml: runtime.record_to`. An empty list, `record_to: []`, records nothing. In any other document, such as one from a library, it is ignored with a warning.
- **A config that came with a project** counts only after `cof trust`, which shows each recorder and where it writes.
- **What may be loaded.** If your config has the list `enabled_plugins`, only what is in it is loaded. An entry can be a kind (`"sqlite"`) or a module.
- **Mistakes are said before the run:** a kind or a setting that doesn't exist, one that is missing, a library that isn't there, an address that can't be read. `cof check` and `cof doctor` say the same.
- **During a run**, a recorder that fails never ends the run. What went wrong is in the state, under `runtime.plugins.events`.

`cof info recorder:<kind>` prints the settings of one kind, and `cof list --extensions` all kinds.

[electricity](https://github.com/KenanKStipek/circuitry/blob/main/electricity/README.md) has no recorders yet. It refuses a run with `record_to` and says so; `cof` runs it.

## Which one to choose

| You want to | Take |
| --- | --- |
| look things up with `grep` or `jq`, or keep the log of a CI job | `jsonl` |
| ask questions about your runs on one computer: how many failed this week, which step is slow | `sqlite`, or `duckdb` for a lot of runs |
| the same for several computers, or a team | `postgres`, `mysql`, or the database that you have |
| keep the whole state of each run, to read it again later | a bucket (`s3`, `gcs`, `azure_blob`, `r2`), or `mongodb` |
| start something when a run ends | `kafka`, `rabbitmq` or `nats` |
| see runs beside your other programs | `opentelemetry`, `datadog`, `prometheus`, `loki`, or what you use |
| hear only of runs that fail | `sentry` |

`runtime.persistence` is another thing: it says where `cof` keeps the state of a run so that it [can go on with it](postgres-persistence.md).

## Every recorder

The column "Without it" is what you get when neither the entry nor the variable says anything. Some recorders need a library that doesn't come with Circuitry; where it is missing, `cof` says so with the command that adds it: [how to add a library](tools.md#how-to-add-a-library).


<!-- recorders:start -->

### Files

[`jsonl`](#jsonl), [`sqlite`](#sqlite), [`duckdb`](#duckdb)

#### jsonl

Adds a line of JSON to a file for everything that happens in a run.

It needs nothing to be installed.

```json
{"runtime": {"record_to": ["jsonl"]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `path` | text | `./circuitry-runs.jsonl` | `CIRCUITRY_JSONL_PATH` | The file. |
| `include_effects` | true or false | `true` | `CIRCUITRY_JSONL_INCLUDE_EFFECTS` | Writes a line for every step. Reports have a line in any case. |

#### sqlite

Writes each run, and each of its steps, into the tables of an SQLite file.

It needs nothing to be installed.

```json
{"runtime": {"record_to": [{"kind": "sqlite", "path": "runs.db"}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `path` | text | `./circuitry-runs.db` | `CIRCUITRY_SQLITE_PATH` | The file. It was called `db_path` before, which goes on working. |
| `store_raw` | true or false | `true`, or `false` where `environment` is `prod` or `test` | `CIRCUITRY_SQLITE_STORE_RAW` | Keeps the whole answer of a tool, too. |

#### duckdb

Writes each run, and each of its steps, into the tables of a DuckDB file.

It needs the library `duckdb`.

```json
{"runtime": {"record_to": [{"kind": "duckdb", "path": "runs.duckdb"}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `path` | text | `./circuitry-runs.duckdb` | `CIRCUITRY_DUCKDB_PATH` | The file. It was called `db_path` before, which goes on working. |
| `store_raw` | true or false | `true`, or `false` where `environment` is `prod` or `test` | `CIRCUITRY_DUCKDB_STORE_RAW` | Keeps the whole answer of a tool, too. |

### Databases

[`postgres`](#postgres), [`cockroachdb`](#cockroachdb), [`mysql`](#mysql), [`mssql`](#mssql), [`clickhouse`](#clickhouse), [`surrealdb`](#surrealdb)

#### postgres

Writes each run, and each of its steps, into the tables of a Postgres database.

It needs the library `psycopg[binary]`. Where only `psycopg2` is there, it goes on working for now, with a warning in every run.

```json
{"runtime": {"record_to": [{"kind": "postgres", "url": {"secret": "postgres_url"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | what `PGHOST`, `PGUSER`, `PGPASSWORD`, `PGDATABASE` and `PGPORT` say | `DATABASE_URL`, `CIRCUITRY_POSTGRES_DSN` | The address of the database, with the login. Such as `postgresql://user:password@host:5432/database`. It was called `dsn` before, which goes on working. |
| `store_raw` | true or false | `true`, or `false` where `environment` is `prod` or `test` | `CIRCUITRY_POSTGRES_STORE_RAW` | Keeps the whole answer of a tool, too. |

#### cockroachdb

Writes each run, and each of its steps, into the tables of a CockroachDB database.

It needs the library `psycopg[binary]`. Where only `psycopg2` is there, it goes on working for now, with a warning in every run.

```json
{"runtime": {"record_to": [{"kind": "cockroachdb", "url": {"secret": "cockroachdb_url"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | **an error** | `CRDB_URL`, `DATABASE_URL` | The address of the database, with the login. Such as `postgresql://user:password@host:26257/database`. It was called `dsn` before, which goes on working. |
| `store_raw` | true or false | `true`, or `false` where `environment` is `prod` or `test` | `CIRCUITRY_COCKROACHDB_STORE_RAW` | Keeps the whole answer of a tool, too. |

#### mysql

Writes each run, and each of its steps, into the tables of a MySQL or MariaDB database.

It needs the library `mysql-connector-python`. It has to have `url`, or `database`.

```json
{"runtime": {"record_to": [{"kind": "mysql", "url": {"secret": "mysql_url"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | nothing | `MYSQL_URL` | The address of the database, with the login. Without it, the other settings say where it is. Such as `mysql://user:password@host:3306/database`. It was called `dsn` before, which goes on working. |
| `host` | text | nothing | `MYSQL_HOST` | The server. |
| `port` | whole number | nothing | `MYSQL_PORT` | Its port, usually 3306. |
| `database` | text | nothing | `MYSQL_DATABASE` | The database. |
| `user` | text | nothing | `MYSQL_USER` | Who logs in. |
| `password` | text | nothing | `MYSQL_PASSWORD` | The password. |
| `store_raw` | true or false | `true`, or `false` where `environment` is `prod` or `test` | `CIRCUITRY_MYSQL_STORE_RAW` | Keeps the whole answer of a tool, too. |

#### mssql

Writes each run, and each of its steps, into the tables of a SQL Server database.

It needs the library `mssql-python`. Where only `pyodbc`, with Microsoft's ODBC driver for SQL Server, is there, it goes on working for now, with a warning in every run. On a small Linux, such as a container, `mssql-python` needs three packages of the system: `libltdl7`, `libkrb5-3` and `libgssapi-krb5-2`, as Debian and Ubuntu call them.

```json
{"runtime": {"record_to": [{"kind": "mssql", "url": {"secret": "mssql_url"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | **an error** | `MSSQL_URL` | The address of the database, with the login, or an ODBC connection string. Such as `mssql://user:password@host:1433/database`. It was called `connection_string` before, which goes on working. |
| `store_raw` | true or false | `true`, or `false` where `environment` is `prod` or `test` | `CIRCUITRY_MSSQL_STORE_RAW` | Keeps the whole answer of a tool, too. |

#### clickhouse

Writes each run, and each of its steps, into the tables of a ClickHouse database.

It needs the library `clickhouse-connect`. It has to have `url`, or `host`.

```json
{"runtime": {"record_to": [{"kind": "clickhouse", "url": {"secret": "clickhouse_url"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | nothing | `CLICKHOUSE_URL` | The address of the database, with the login. Without it, the other settings say where it is. Such as `http://user:password@host:8123/database`. |
| `host` | text | nothing | `CLICKHOUSE_HOST` | The server. |
| `port` | whole number | nothing | `CLICKHOUSE_PORT` | Its port, usually 8123. |
| `database` | text | nothing | `CLICKHOUSE_DATABASE` | The database. |
| `user` | text | nothing | `CLICKHOUSE_USER` | Who logs in. It was called `username` before, which goes on working. |
| `password` | text | nothing | `CLICKHOUSE_PASSWORD` | The password. |
| `store_raw` | true or false | `true`, or `false` where `environment` is `prod` or `test` | `CIRCUITRY_CLICKHOUSE_STORE_RAW` | Keeps the whole answer of a tool, too. |

#### surrealdb

Writes each run, and each of its steps, into the tables of a SurrealDB database.

It needs the library `surrealdb`.

```json
{"runtime": {"record_to": ["surrealdb"]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | `ws://localhost:8000/rpc` | `SURREAL_URL` | The address of the server. Such as `ws://localhost:8000/rpc`. |
| `namespace` | text | `circuitry` | `SURREAL_NAMESPACE` | The namespace. |
| `database` | text | `circuitry` | `SURREAL_DATABASE` | The database. |
| `user` | text | nothing | `SURREAL_USER` | Who logs in. |
| `password` | text | nothing | `SURREAL_PASS` | The password. |
| `token` | text | nothing | `SURREAL_TOKEN` | Logs in with a token, in place of a user and a password. |
| `store_raw` | true or false | `true`, or `false` where `environment` is `prod` or `test` | `CIRCUITRY_SURREALDB_STORE_RAW` | Keeps the whole answer of a tool, too. |

### Documents and keys

[`mongodb`](#mongodb), [`couchdb`](#couchdb), [`firestore`](#firestore), [`elasticsearch`](#elasticsearch), [`opensearch`](#opensearch), [`redis`](#redis), [`memcached`](#memcached), [`dynamodb`](#dynamodb)

#### mongodb

Keeps the state of each run as a document in a MongoDB collection.

It needs the library `pymongo`.

```json
{"runtime": {"record_to": ["mongodb"]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | `mongodb://localhost:27017` | `MONGODB_URI` | The address of the server, with the login. Such as `mongodb://user:password@host:27017`. It was called `uri` before, which goes on working. |
| `database` | text | `circuitry` | `MONGODB_DATABASE` | The database. |
| `collection` | text | `runs` | `MONGODB_COLLECTION` | The collection. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

#### couchdb

Keeps the state of each run as a document in a CouchDB database.

It needs the library `requests`. It has to have `url`, or `host` and `database`.

```json
{"runtime": {"record_to": [{"kind": "couchdb", "url": {"secret": "couchdb_url"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | nothing | `COUCHDB_URL` | The address of the database, with the login. Without it, the other settings say where it is. Such as `http://user:password@host:5984/database`. |
| `host` | text | nothing | `COUCHDB_HOST` | The server, with its port: `localhost:5984`, or `https://` before it. Such as `https://host:6984`. |
| `database` | text | nothing | `COUCHDB_DATABASE` | The database. |
| `user` | text | nothing | `COUCHDB_USER` | Who logs in. |
| `password` | text | nothing | `COUCHDB_PASSWORD` | The password. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

#### firestore

Keeps the state of each run as a document in Google Firestore.

It needs the library `google-cloud-firestore`. It logs in as Google's own tools do, such as with `GOOGLE_APPLICATION_CREDENTIALS`.

```json
{"runtime": {"record_to": ["firestore"]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `collection` | text | `runs` | `FIRESTORE_COLLECTION` | The collection. |
| `project` | text | the one of your login | `FIRESTORE_PROJECT` | The project at Google Cloud. |
| `database` | text | `(default)` | `FIRESTORE_DATABASE` | The database. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

#### elasticsearch

Keeps the state of each run as a document in an Elasticsearch index.

It needs the library `elasticsearch`.

```json
{"runtime": {"record_to": [{"kind": "elasticsearch", "url": {"secret": "elasticsearch_url"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | **an error** | `ES_URL`, `ELASTICSEARCH_URL` | The address of the server. Such as `https://user:password@host:9200`. |
| `api_key` | text | nothing | `ELASTICSEARCH_API_KEY` | The key. |
| `index` | text | `circuitry-runs` | none | The index. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

#### opensearch

Keeps the state of each run as a document in an OpenSearch index.

It needs the library `opensearch-py`.

```json
{"runtime": {"record_to": [{"kind": "opensearch", "url": {"secret": "opensearch_url"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | **an error** | `OPENSEARCH_URL` | The address of the server. Such as `https://user:password@host:9200`. |
| `user` | text | nothing | `OPENSEARCH_USER` | Who logs in. |
| `password` | text | nothing | `OPENSEARCH_PASSWORD` | The password. |
| `index` | text | `circuitry-runs` | none | The index. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

#### redis

Keeps the state of each run as JSON in Redis, under the key `run:<run id>`.

It needs the library `redis`.

```json
{"runtime": {"record_to": ["redis"]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | `redis://localhost:6379` | `REDIS_URL` | The address of the server, with the login. Such as `redis://:password@host:6379/0`. |
| `key_prefix` | text | nothing | none | What stands before `run:` in each key. |
| `ttl_seconds` | whole number | for ever | none | How long a run is kept, in seconds. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

#### memcached

Keeps the state of each run as JSON in Memcached, under the key `run:<run id>`.

It needs the library `pymemcache`. Memcached forgets everything when it restarts, and has no list of what is in it.

```json
{"runtime": {"record_to": ["memcached"]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | `localhost:11211` | `MEMCACHED_URL` | The server, with its port. Such as `host:11211`. |
| `ttl_seconds` | whole number | as long as the server has room | none | How long a run is kept, in seconds. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

#### dynamodb

Keeps the state of each run as an item in a DynamoDB table.

It needs the library `boto3`. The table has to be there, with `run_id` (a text) as its partition key. It logs in as AWS's own tools do.

```json
{"runtime": {"record_to": [{"kind": "dynamodb", "table": "runs"}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `table` | text | **an error** | `DYNAMODB_TABLE` | The table. |
| `region` | text | the one of your login | `DYNAMODB_REGION` | The region of AWS. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

### Buckets

[`s3`](#s3), [`gcs`](#gcs), [`azure_blob`](#azure_blob), [`r2`](#r2)

#### s3

Writes the state of each run into a file of its own in an S3 bucket.

It needs the library `boto3`. It logs in as AWS's own tools do.

```json
{"runtime": {"record_to": [{"kind": "s3", "bucket": "runs"}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `bucket` | text | **an error** | `S3_BUCKET` | The bucket. |
| `prefix` | text | `runs/` | `S3_PREFIX` | What the name of each file begins with. |
| `region` | text | the one of your login | `AWS_REGION`, `S3_REGION` | The region of AWS. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

#### gcs

Writes the state of each run into a file of its own in a bucket of Google Cloud Storage.

It needs the library `google-cloud-storage`. It logs in as Google's own tools do, such as with `GOOGLE_APPLICATION_CREDENTIALS`.

```json
{"runtime": {"record_to": [{"kind": "gcs", "bucket": "runs"}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `bucket` | text | **an error** | `GCS_BUCKET` | The bucket. |
| `prefix` | text | `runs/` | `GCS_PREFIX` | What the name of each file begins with. |
| `project` | text | the one of your login | `GCS_PROJECT` | The project at Google Cloud. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

#### azure_blob

Writes the state of each run into a file of its own in a container of Azure Blob Storage.

It needs the libraries `azure-storage-blob` and `azure-identity`. It has to have `url`, or `account_url`.

```json
{"runtime": {"record_to": [{"kind": "azure_blob", "container": "runs", "url": "DefaultEndpointsProtocol=https;AccountName=name;AccountKey=key;EndpointSuffix=core.windows.net"}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `container` | text | **an error** | `AZURE_BLOB_CONTAINER` | The container. |
| `url` | text | nothing | `AZURE_STORAGE_CONNECTION_STRING` | The connection string that Azure shows for the storage account, with its key. Such as `DefaultEndpointsProtocol=https;AccountName=name;AccountKey=key;EndpointSuffix=core.windows.net`. It was called `connection_string` before, which goes on working. |
| `account_url` | text | nothing | `AZURE_STORAGE_ACCOUNT_URL` | The address of the storage account, in place of `url`: it then logs in as Azure's own tools do. Such as `https://name.blob.core.windows.net`. |
| `prefix` | text | `runs/` | none | What the name of each file begins with. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

#### r2

Writes the state of each run into a file of its own in a bucket of Cloudflare R2.

It needs the library `boto3`.

```json
{"runtime": {"record_to": [{"kind": "r2", "bucket": "runs", "account_id": "runs", "access_key_id": "runs", "secret_access_key": {"secret": "r2_secret_access_key"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `bucket` | text | **an error** | `R2_BUCKET` | The bucket. |
| `account_id` | text | **an error** | `R2_ACCOUNT_ID` | The ID of your account. |
| `access_key_id` | text | **an error** | `R2_ACCESS_KEY_ID` | The ID of the key. |
| `secret_access_key` | text | **an error** | `R2_SECRET_ACCESS_KEY` | The key. |
| `prefix` | text | `runs/` | none | What the name of each file begins with. |
| `endpoint_url` | text | `https://<account_id>.r2.cloudflarestorage.com` | none | The address of R2. Such as `https://<account_id>.eu.r2.cloudflarestorage.com`. |
| `update_per_effect` | true or false | `false` | none | Writes the state again after every step, so that you can watch a run. |

### Messages

[`kafka`](#kafka), [`rabbitmq`](#rabbitmq), [`nats`](#nats)

#### kafka

Sends a message to a Kafka topic for everything that happens in a run.

It needs the library `confluent-kafka`.

```json
{"runtime": {"record_to": [{"kind": "kafka", "brokers": "localhost:9092"}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `brokers` | text | **an error** | `KAFKA_BROKERS`, `KAFKA_BOOTSTRAP_SERVERS` | The servers, with commas between them: `one:9092,two:9092`. |
| `topic` | text | `circuitry-runs` | none | Where the messages go. |
| `publish_per_effect` | true or false | `true` | none | Sends a message for every step and every report. |
| `client_id` | text | nothing | none | What it calls itself. |
| `producer_config` | mapping | nothing | none | Other settings of the library, by its own names, such as `sasl.password`. |

#### rabbitmq

Sends a message to RabbitMQ for everything that happens in a run.

It needs the library `pika`.

```json
{"runtime": {"record_to": ["rabbitmq"]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | `amqp://guest:guest@localhost:5672/` | `RABBITMQ_URL` | The address of the server, with the login. Such as `amqp://user:password@host:5672/`. |
| `topic` | text | `circuitry-runs` | none | The queue, or the routing key where there is an `exchange`. |
| `publish_per_effect` | true or false | `true` | none | Sends a message for every step and every report. |
| `exchange` | text | RabbitMQ's own, which sends to the queue `topic` | none | The exchange. |
| `exchange_type` | text | `direct` | none | What kind of exchange it is. |
| `durable` | true or false | `false` | none | The queue, or the exchange, is there after a restart. |

#### nats

Sends a message to NATS for everything that happens in a run.

It needs the library `nats-py`.

```json
{"runtime": {"record_to": ["nats"]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | `nats://localhost:4222` | `NATS_URL` | The address of the server, with the login. Such as `nats://user:password@host:4222`. |
| `topic` | text | `circuitry-runs` | none | Where the messages go. |
| `publish_per_effect` | true or false | `true` | none | Sends a message for every step and every report. |

### Logs, traces and numbers

[`opentelemetry`](#opentelemetry), [`honeycomb`](#honeycomb), [`sentry`](#sentry), [`datadog`](#datadog), [`prometheus`](#prometheus), [`cloudwatch`](#cloudwatch), [`loki`](#loki)

#### opentelemetry

Sends a trace of each run, with a span for each step, to an OpenTelemetry collector.

It needs the libraries `opentelemetry-api`, `opentelemetry-sdk` and `opentelemetry-exporter-otlp-proto-http`. The other variables of OpenTelemetry (`OTEL_...`) count, too.

```json
{"runtime": {"record_to": ["opentelemetry"]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `endpoint` | text | the spans are printed on the screen | `OTEL_EXPORTER_OTLP_ENDPOINT` | The address of the collector, without `/v1/traces`. Such as `http://localhost:4318`. |
| `service_name` | text | `circuitry` | `OTEL_SERVICE_NAME` | What the traces call Circuitry. |

#### honeycomb

Sends a trace of each run to Honeycomb.

It needs the libraries `opentelemetry-api`, `opentelemetry-sdk` and `opentelemetry-exporter-otlp-proto-http`.

```json
{"runtime": {"record_to": [{"kind": "honeycomb", "api_key": {"secret": "honeycomb_api_key"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `api_key` | text | **an error** | `HONEYCOMB_API_KEY` | The key. |
| `dataset` | text | `circuitry` | `HONEYCOMB_DATASET` | The dataset. |
| `api_host` | text | `https://api.honeycomb.io` | `HONEYCOMB_API_HOST` | The address of Honeycomb, such as the one for Europe. Such as `https://api.eu1.honeycomb.io`. |

#### sentry

Tells Sentry when a run fails, with the steps that came before.

It needs the library `sentry-sdk`. It can be there only once: Sentry's library has one address for the whole program.

```json
{"runtime": {"record_to": [{"kind": "sentry", "url": "https://key@o0.ingest.sentry.io/0"}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | **an error** | `SENTRY_DSN` | The address that Sentry shows for your project (its DSN). Such as `https://key@o0.ingest.sentry.io/0`. It was called `dsn` before, which goes on working. |

#### datadog

Counts runs, steps and tokens in Datadog, through the agent on the same computer.

It needs the library `datadog`. It can be there only once: Datadog's library has one key for the whole program.

```json
{"runtime": {"record_to": [{"kind": "datadog", "api_key": {"secret": "datadog_api_key"}}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `api_key` | text | **an error** | `DD_API_KEY` | The key. |
| `app_key` | text | nothing | `DD_APP_KEY` | The key of the application. |

#### prometheus

Counts runs, steps and tokens for Prometheus.

It needs the library `prometheus-client`.

```json
{"runtime": {"record_to": ["prometheus"]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `pushgateway` | text | they stay in the program, for one that embeds Circuitry | `PROMETHEUS_PUSHGATEWAY` | The Pushgateway that gets the numbers at the end of a run. Such as `http://host:9091`. |
| `job` | text | `circuitry` | `PROMETHEUS_JOB` | What the numbers are sent as. |

#### cloudwatch

Writes a line to CloudWatch Logs for everything that happens in a run.

It needs the library `boto3`. The log group has to be there. It logs in as AWS's own tools do.

```json
{"runtime": {"record_to": [{"kind": "cloudwatch", "log_group": "runs"}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `log_group` | text | **an error** | `CLOUDWATCH_LOG_GROUP` | The log group. |
| `log_stream` | text | one for each run, `circuitry-<run id>` | none | The log stream. |
| `region` | text | the one of your login | `CLOUDWATCH_REGION` | The region of AWS. |

#### loki

Writes a line to Grafana Loki for everything that happens in a run.

It needs the library `requests`.

```json
{"runtime": {"record_to": [{"kind": "loki", "url": "http://host:3100"}]}}
```

| Setting | Value | Without it | Variable | What it does |
| --- | --- | --- | --- | --- |
| `url` | text | **an error** | `LOKI_URL` | The address of the server. Such as `http://host:3100`. |
| `user` | text | nothing | `LOKI_USER` | Who logs in. |
| `password` | text | nothing | `LOKI_PASSWORD` | The password. |
| `labels` | mapping | nothing | none | More labels for each line. |

<!-- recorders:end -->

## What is in the tables

All recorders for SQL databases (`sqlite`, `duckdb`, `postgres`, `cockroachdb`, `mysql`, `mssql`, `clickhouse`) write the same two tables, and make them if they aren't there.

`runs` has one row for each run: `run_id`, `orchestration_path`, `status` (`running`, then `success` or `failed`), `started_at`, `ended_at`, `error`, and `inputs` as JSON.

`effect_results` has one row for each step: `run_id`, `state_path` (`prime.my_loop.iter_3.handle`), `effect_name`, `effect_type` (`prompt`, `tool`, `dynamic`, `loop` or `effect`), `parent_path`, `iteration_index`, `value` and `raw` as JSON, `tokens_sent`, `tokens_received`, `started_at`, `ended_at`, `status` and `error`.

`surrealdb` has the same with two differences: the second table is called `effects`, and `inputs`, `value` and `raw` are objects instead of JSON.

`raw` is the whole answer of a tool, redacted and cut in the same way as [`meta.raw` in the state](orchestration-reference.md#tool). A prompt never has one. It is kept only if `store_raw` is true. Without that setting, it depends on `environment` in the config (or `CIRCUITRY_ENV`): in `dev` it is kept, in `prod` and `test` it isn't.

The stores for documents and keys and the buckets have one entry for each run, with its state, and write it when the run starts and when it ends. With `update_per_effect: true` they write it after each step, too.

## What becomes of a report

A [`report`](orchestration-reference.md#report) is no step, so the recorders with tables don't have it, and those that keep the whole state have it there if it has a name. The others write it down in their own way:

| Recorder | A report is |
| --- | --- |
| `jsonl` | a line, whatever `include_effects` says |
| `kafka`, `rabbitmq`, `nats` | a message, if `publish_per_effect` is true |
| `opentelemetry`, `honeycomb` | an event of the run's span |
| `sentry` | a breadcrumb |
| `datadog`, `prometheus` | a count, `circuitry.reports` or `circuitry_reports_total`, by its level |
| `cloudwatch`, `loki` | a line; for `loki` with the label `level` |
