"""What writes a run down: one table of all kinds of recorders.

``runtime.record_to`` names a recorder by its kind, with its settings beside it.
:data:`KINDS` says of each kind what it does, what it needs, and for each of its
settings the name, what kind of value it is, its default and the environment
variables that it can come from. Everything that tells about recorders reads it:
the check of ``runtime.record_to``, ``docs/recorders.md``, ``cof info
recorder:<kind>``, ``cof list --extensions --json`` and ``schema/recorders.json``
(``scripts/generate-tool-params.py`` writes the files). The recorders themselves get
their settings through it, too (``recorders.settings``).

``tests/recorders/test_kinds.py`` runs every kind against its table: a setting that
its code doesn't read fails, and one that the table doesn't have can't be read.
"""

from __future__ import annotations

from collections.abc import Iterator
from dataclasses import dataclass
from typing import Any

#: The package with the recorders that come with Circuitry.
PACKAGE = "circuitry.runtime_plugins"

#: The kinds of values, and how a person says them.
VALUES: dict[str, str] = {
    "text": "text",
    "int": "whole number",
    "bool": "true or false",
    "mapping": "mapping",
}

#: What the recorders write to, in the order that a person reads them.
GROUPS: tuple[str, ...] = (
    "Files",
    "Databases",
    "Documents and keys",
    "Buckets",
    "Messages",
    "Logs, traces and numbers",
)


@dataclass(frozen=True)
class Setting:
    """One setting of a recorder."""

    name: str
    #: One sentence.
    about: str
    #: What it can be, from :data:`VALUES`.
    value: str = "text"
    default: Any = None
    #: What happens without it, in words, where that isn't one value.
    default_about: str = ""
    needed: bool = False
    #: The environment variables that it can come from: the first one that is set.
    variables: tuple[str, ...] = ()
    #: Nobody is ever shown its value. For an address, that goes for the login in it.
    is_secret: bool = False
    #: It is an address, and begins with one of these, as a URL does.
    schemes: tuple[str, ...] = ()
    #: It is an address that can also begin with the host: ``localhost:11211``.
    is_bare: bool = False
    #: It is an address, and can be a text of names with values (``host=db port=5432``).
    in_pairs: bool = False
    #: How such an address is written.
    example: str = ""
    #: What it was called before; that goes on working.
    old_names: tuple[str, ...] = ()
    #: Settings that say the same in another way: where an entry has one of them, the
    #: environment variables of this one don't count.
    or_else: tuple[str, ...] = ()
    #: The address that can have the same in its login. Where an entry has one with a login,
    #: the environment variables of this setting don't count: they are for another server.
    or_login_in: str = ""

    @property
    def is_address(self) -> bool:
        return bool(self.schemes) or self.in_pairs


@dataclass(frozen=True)
class RecorderKind:
    """One kind of recorder."""

    name: str
    #: What it writes to, from :data:`GROUPS`.
    group: str
    #: What it does, in one sentence.
    about: str
    settings: tuple[Setting, ...] = ()
    #: The extra of the package ``circuitry-cof`` with the libraries it needs.
    extra: str = ""
    #: The sets of settings of which one has to be there.
    one_of: tuple[tuple[str, ...], ...] = ()
    #: What else there is to know, in a sentence or two.
    setup: str = ""
    #: Why there can't be two of it in one run.
    only_once: str = ""
    #: The module in :data:`PACKAGE`, where it isn't called like the kind.
    file: str = ""
    #: What the old form calls it, under ``runtime.runtime_plugins``.
    old_name: str = ""

    @property
    def module(self) -> str:
        return f"{PACKAGE}.{self.file or self.name}"

    @property
    def name_in_old_form(self) -> str:
        return self.old_name or self.name

    def setting(self, name: str) -> Setting | None:
        """The setting with this name, or with this old one."""
        return next((it for it in self.settings if name in (it.name, *it.old_names)), None)


def _raw(kind: str) -> Setting:
    return Setting(
        "store_raw",
        "Keeps the whole answer of a tool, too.",
        "bool",
        default_about="`true`, or `false` where `environment` is `prod` or `test`",
        variables=(f"CIRCUITRY_{kind.upper()}_STORE_RAW",),
    )


_EACH_STEP = Setting(
    "update_per_effect",
    "Writes the state again after every step, so that you can watch a run.",
    "bool",
    default=False,
)
_PREFIX = Setting("prefix", "What the name of each file begins with.", default="runs/")
_TOPIC = Setting("topic", "Where the messages go.", default="circuitry-runs")
_MESSAGE_FOR_EACH_STEP = Setting(
    "publish_per_effect", "Sends a message for every step and every report.", "bool", default=True
)
_POSTGRES_ADDRESS = "postgresql://user:password@host:5432/database"
_OLD_DRIVER = "Where only {} is there, it goes on working for now, with a warning in every run."
_A_BUCKET_FILE = "Writes the state of each run into a file of its own"


def _login(prefix: str, *old_names_of_user: str, or_in: str = "") -> tuple[Setting, ...]:
    """*or_in* is the address that can have the login, too."""
    return (
        Setting(
            "user",
            "Who logs in.",
            variables=(f"{prefix}_USER",),
            old_names=old_names_of_user,
            or_login_in=or_in,
        ),
        Setting(
            "password",
            "The password.",
            variables=(f"{prefix}_PASSWORD",),
            is_secret=True,
            or_login_in=or_in,
        ),
    )


def _place(prefix: str, port: int) -> tuple[Setting, ...]:
    return (
        Setting("host", "The server.", variables=(f"{prefix}_HOST",)),
        Setting("port", f"Its port, usually {port}.", "int", variables=(f"{prefix}_PORT",)),
        Setting("database", "The database.", variables=(f"{prefix}_DATABASE",)),
    )


_IN_PARTS = ("host", "port", "database", "user", "password")

_ALL: tuple[RecorderKind, ...] = (
    RecorderKind(
        "jsonl",
        "Files",
        "Adds a line of JSON to a file for everything that happens in a run.",
        settings=(
            Setting(
                "path",
                "The file.",
                default="./circuitry-runs.jsonl",
                variables=("CIRCUITRY_JSONL_PATH",),
            ),
            Setting(
                "include_effects",
                "Writes a line for every step. Reports have a line in any case.",
                "bool",
                default=True,
                variables=("CIRCUITRY_JSONL_INCLUDE_EFFECTS",),
            ),
        ),
        file="jsonl_file",
        old_name="jsonl-file",
    ),
    RecorderKind(
        "sqlite",
        "Files",
        "Writes each run, and each of its steps, into the tables of an SQLite file.",
        settings=(
            Setting(
                "path",
                "The file.",
                default="./circuitry-runs.db",
                variables=("CIRCUITRY_SQLITE_PATH",),
                old_names=("db_path",),
            ),
            _raw("sqlite"),
        ),
    ),
    RecorderKind(
        "duckdb",
        "Files",
        "Writes each run, and each of its steps, into the tables of a DuckDB file.",
        settings=(
            Setting(
                "path",
                "The file.",
                default="./circuitry-runs.duckdb",
                variables=("CIRCUITRY_DUCKDB_PATH",),
                old_names=("db_path",),
            ),
            _raw("duckdb"),
        ),
        extra="duckdb",
    ),
    RecorderKind(
        "postgres",
        "Databases",
        "Writes each run, and each of its steps, into the tables of a Postgres database.",
        settings=(
            Setting(
                "url",
                "The address of the database, with the login.",
                default_about="what `PGHOST`, `PGUSER`, `PGPASSWORD`, `PGDATABASE` and `PGPORT` say",
                variables=("DATABASE_URL", "CIRCUITRY_POSTGRES_DSN"),
                is_secret=True,
                schemes=("postgresql", "postgres"),
                in_pairs=True,
                example=_POSTGRES_ADDRESS,
                old_names=("dsn",),
            ),
            _raw("postgres"),
        ),
        extra="postgres",
        setup=_OLD_DRIVER.format("`psycopg2`"),
    ),
    RecorderKind(
        "cockroachdb",
        "Databases",
        "Writes each run, and each of its steps, into the tables of a CockroachDB database.",
        settings=(
            Setting(
                "url",
                "The address of the database, with the login.",
                needed=True,
                variables=("CRDB_URL", "DATABASE_URL"),
                is_secret=True,
                schemes=("postgresql", "postgres"),
                in_pairs=True,
                example="postgresql://user:password@host:26257/database",
                old_names=("dsn",),
            ),
            _raw("cockroachdb"),
        ),
        extra="cockroachdb",
        setup=_OLD_DRIVER.format("`psycopg2`"),
    ),
    RecorderKind(
        "mysql",
        "Databases",
        "Writes each run, and each of its steps, into the tables of a MySQL or MariaDB database.",
        settings=(
            Setting(
                "url",
                "The address of the database, with the login. Without it, the other settings say where it is.",
                variables=("MYSQL_URL",),
                is_secret=True,
                schemes=("mysql", "mariadb"),
                example="mysql://user:password@host:3306/database",
                old_names=("dsn",),
                or_else=_IN_PARTS,
            ),
            *_place("MYSQL", 3306),
            *_login("MYSQL"),
            _raw("mysql"),
        ),
        one_of=(("url",), ("database",)),
        extra="mysql",
    ),
    RecorderKind(
        "mssql",
        "Databases",
        "Writes each run, and each of its steps, into the tables of a SQL Server database.",
        settings=(
            Setting(
                "url",
                "The address of the database, with the login, or an ODBC connection string.",
                needed=True,
                variables=("MSSQL_URL",),
                is_secret=True,
                schemes=("mssql", "sqlserver"),
                in_pairs=True,
                example="mssql://user:password@host:1433/database",
                old_names=("connection_string",),
            ),
            _raw("mssql"),
        ),
        extra="mssql",
        setup=_OLD_DRIVER.format("`pyodbc`, with Microsoft's ODBC driver for SQL Server,")
        + " On a small Linux, such as a container, `mssql-python` needs three packages of the system: "
        "`libltdl7`, `libkrb5-3` and `libgssapi-krb5-2`, as Debian and Ubuntu call them.",
    ),
    RecorderKind(
        "clickhouse",
        "Databases",
        "Writes each run, and each of its steps, into the tables of a ClickHouse database.",
        settings=(
            Setting(
                "url",
                "The address of the database, with the login. Without it, the other settings say where it is.",
                variables=("CLICKHOUSE_URL",),
                is_secret=True,
                schemes=("http", "https"),
                example="http://user:password@host:8123/database",
                or_else=_IN_PARTS,
            ),
            *_place("CLICKHOUSE", 8123),
            *_login("CLICKHOUSE", "username"),
            _raw("clickhouse"),
        ),
        one_of=(("url",), ("host",)),
        extra="clickhouse",
    ),
    RecorderKind(
        "surrealdb",
        "Databases",
        "Writes each run, and each of its steps, into the tables of a SurrealDB database.",
        settings=(
            Setting(
                "url",
                "The address of the server.",
                default="ws://localhost:8000/rpc",
                variables=("SURREAL_URL",),
                is_secret=True,
                schemes=("ws", "wss", "http", "https", "mem", "memory", "file", "surrealkv", "rocksdb"),
                example="ws://localhost:8000/rpc",
            ),
            Setting("namespace", "The namespace.", default="circuitry", variables=("SURREAL_NAMESPACE",)),
            Setting("database", "The database.", default="circuitry", variables=("SURREAL_DATABASE",)),
            Setting("user", "Who logs in.", variables=("SURREAL_USER",), or_login_in="url"),
            Setting(
                "password",
                "The password.",
                variables=("SURREAL_PASS",),
                is_secret=True,
                or_login_in="url",
            ),
            Setting(
                "token",
                "Logs in with a token, in place of a user and a password.",
                variables=("SURREAL_TOKEN",),
                is_secret=True,
                or_else=("user", "password"),
                or_login_in="url",
            ),
            _raw("surrealdb"),
        ),
        extra="surrealdb",
    ),
    RecorderKind(
        "mongodb",
        "Documents and keys",
        "Keeps the state of each run as a document in a MongoDB collection.",
        settings=(
            Setting(
                "url",
                "The address of the server, with the login.",
                default="mongodb://localhost:27017",
                variables=("MONGODB_URI",),
                is_secret=True,
                schemes=("mongodb", "mongodb+srv"),
                example="mongodb://user:password@host:27017",
                old_names=("uri",),
            ),
            Setting("database", "The database.", default="circuitry", variables=("MONGODB_DATABASE",)),
            Setting("collection", "The collection.", default="runs", variables=("MONGODB_COLLECTION",)),
            _EACH_STEP,
        ),
        extra="mongodb",
    ),
    RecorderKind(
        "couchdb",
        "Documents and keys",
        "Keeps the state of each run as a document in a CouchDB database.",
        settings=(
            Setting(
                "url",
                "The address of the database, with the login. Without it, the other settings say where it is.",
                variables=("COUCHDB_URL",),
                is_secret=True,
                schemes=("http", "https"),
                example="http://user:password@host:5984/database",
                or_else=("host", "database", "user", "password"),
            ),
            Setting(
                "host",
                "The server, with its port: `localhost:5984`, or `https://` before it.",
                variables=("COUCHDB_HOST",),
                is_secret=True,
                schemes=("http", "https"),
                is_bare=True,
                example="https://host:6984",
            ),
            Setting("database", "The database.", variables=("COUCHDB_DATABASE",)),
            *_login("COUCHDB", or_in="host"),
            _EACH_STEP,
        ),
        one_of=(("url",), ("host", "database")),
        extra="couchdb",
    ),
    RecorderKind(
        "firestore",
        "Documents and keys",
        "Keeps the state of each run as a document in Google Firestore.",
        settings=(
            Setting("collection", "The collection.", default="runs", variables=("FIRESTORE_COLLECTION",)),
            Setting(
                "project",
                "The project at Google Cloud.",
                default_about="the one of your login",
                variables=("FIRESTORE_PROJECT",),
            ),
            Setting("database", "The database.", default="(default)", variables=("FIRESTORE_DATABASE",)),
            _EACH_STEP,
        ),
        extra="firestore",
        setup="It logs in as Google's own tools do, such as with `GOOGLE_APPLICATION_CREDENTIALS`.",
    ),
    RecorderKind(
        "elasticsearch",
        "Documents and keys",
        "Keeps the state of each run as a document in an Elasticsearch index.",
        settings=(
            Setting(
                "url",
                "The address of the server.",
                needed=True,
                variables=("ES_URL", "ELASTICSEARCH_URL"),
                is_secret=True,
                schemes=("http", "https"),
                example="https://user:password@host:9200",
            ),
            Setting(
                "api_key",
                "The key.",
                variables=("ELASTICSEARCH_API_KEY",),
                is_secret=True,
                or_login_in="url",
            ),
            Setting("index", "The index.", default="circuitry-runs"),
            _EACH_STEP,
        ),
        extra="elasticsearch",
    ),
    RecorderKind(
        "opensearch",
        "Documents and keys",
        "Keeps the state of each run as a document in an OpenSearch index.",
        settings=(
            Setting(
                "url",
                "The address of the server.",
                needed=True,
                variables=("OPENSEARCH_URL",),
                is_secret=True,
                schemes=("http", "https"),
                example="https://user:password@host:9200",
            ),
            *_login("OPENSEARCH", or_in="url"),
            Setting("index", "The index.", default="circuitry-runs"),
            _EACH_STEP,
        ),
        extra="opensearch",
    ),
    RecorderKind(
        "redis",
        "Documents and keys",
        "Keeps the state of each run as JSON in Redis, under the key `run:<run id>`.",
        settings=(
            Setting(
                "url",
                "The address of the server, with the login.",
                default="redis://localhost:6379",
                variables=("REDIS_URL",),
                is_secret=True,
                schemes=("redis", "rediss", "unix"),
                example="redis://:password@host:6379/0",
            ),
            Setting("key_prefix", "What stands before `run:` in each key."),
            Setting(
                "ttl_seconds", "How long a run is kept, in seconds.", "int", default_about="for ever"
            ),
            _EACH_STEP,
        ),
        extra="redis",
    ),
    RecorderKind(
        "memcached",
        "Documents and keys",
        "Keeps the state of each run as JSON in Memcached, under the key `run:<run id>`.",
        settings=(
            Setting(
                "url",
                "The server, with its port.",
                default="localhost:11211",
                variables=("MEMCACHED_URL",),
                is_secret=True,
                schemes=("memcached", "tcp"),
                is_bare=True,
                example="host:11211",
            ),
            Setting(
                "ttl_seconds",
                "How long a run is kept, in seconds.",
                "int",
                default_about="as long as the server has room",
            ),
            _EACH_STEP,
        ),
        extra="memcached",
        setup="Memcached forgets everything when it restarts, and has no list of what is in it.",
    ),
    RecorderKind(
        "dynamodb",
        "Documents and keys",
        "Keeps the state of each run as an item in a DynamoDB table.",
        settings=(
            Setting("table", "The table.", needed=True, variables=("DYNAMODB_TABLE",)),
            Setting(
                "region",
                "The region of AWS.",
                default_about="the one of your login",
                variables=("DYNAMODB_REGION",),
            ),
            _EACH_STEP,
        ),
        extra="dynamodb",
        setup=(
            "The table has to be there, with `run_id` (a text) as its partition key. "
            "It logs in as AWS's own tools do."
        ),
    ),
    RecorderKind(
        "s3",
        "Buckets",
        f"{_A_BUCKET_FILE} in an S3 bucket.",
        settings=(
            Setting("bucket", "The bucket.", needed=True, variables=("S3_BUCKET",)),
            Setting("prefix", _PREFIX.about, default="runs/", variables=("S3_PREFIX",)),
            Setting(
                "region",
                "The region of AWS.",
                default_about="the one of your login",
                variables=("AWS_REGION", "S3_REGION"),
            ),
            _EACH_STEP,
        ),
        extra="s3-runtime",
        setup="It logs in as AWS's own tools do.",
    ),
    RecorderKind(
        "gcs",
        "Buckets",
        f"{_A_BUCKET_FILE} in a bucket of Google Cloud Storage.",
        settings=(
            Setting("bucket", "The bucket.", needed=True, variables=("GCS_BUCKET",)),
            Setting("prefix", _PREFIX.about, default="runs/", variables=("GCS_PREFIX",)),
            Setting(
                "project",
                "The project at Google Cloud.",
                default_about="the one of your login",
                variables=("GCS_PROJECT",),
            ),
            _EACH_STEP,
        ),
        extra="gcs",
        setup="It logs in as Google's own tools do, such as with `GOOGLE_APPLICATION_CREDENTIALS`.",
    ),
    RecorderKind(
        "azure_blob",
        "Buckets",
        f"{_A_BUCKET_FILE} in a container of Azure Blob Storage.",
        settings=(
            Setting("container", "The container.", needed=True, variables=("AZURE_BLOB_CONTAINER",)),
            Setting(
                "url",
                "The connection string that Azure shows for the storage account, with its key.",
                variables=("AZURE_STORAGE_CONNECTION_STRING",),
                is_secret=True,
                in_pairs=True,
                example="DefaultEndpointsProtocol=https;AccountName=name;AccountKey=key;EndpointSuffix=core.windows.net",
                old_names=("connection_string",),
                or_else=("account_url",),
            ),
            Setting(
                "account_url",
                "The address of the storage account, in place of `url`: it then logs in as Azure's own tools do.",
                variables=("AZURE_STORAGE_ACCOUNT_URL",),
                schemes=("https", "http"),
                is_secret=True,
                example="https://name.blob.core.windows.net",
            ),
            _PREFIX,
            _EACH_STEP,
        ),
        one_of=(("url",), ("account_url",)),
        extra="azure-blob",
        old_name="azure-blob",
    ),
    RecorderKind(
        "r2",
        "Buckets",
        f"{_A_BUCKET_FILE} in a bucket of Cloudflare R2.",
        settings=(
            Setting("bucket", "The bucket.", needed=True, variables=("R2_BUCKET",)),
            Setting("account_id", "The ID of your account.", needed=True, variables=("R2_ACCOUNT_ID",)),
            Setting("access_key_id", "The ID of the key.", needed=True, variables=("R2_ACCESS_KEY_ID",)),
            Setting(
                "secret_access_key",
                "The key.",
                needed=True,
                variables=("R2_SECRET_ACCESS_KEY",),
                is_secret=True,
            ),
            _PREFIX,
            Setting(
                "endpoint_url",
                "The address of R2.",
                default_about="`https://<account_id>.r2.cloudflarestorage.com`",
                schemes=("https", "http"),
                is_secret=True,
                example="https://<account_id>.eu.r2.cloudflarestorage.com",
            ),
            _EACH_STEP,
        ),
        extra="r2",
    ),
    RecorderKind(
        "kafka",
        "Messages",
        "Sends a message to a Kafka topic for everything that happens in a run.",
        settings=(
            Setting(
                "brokers",
                "The servers, with commas between them: `one:9092,two:9092`.",
                needed=True,
                variables=("KAFKA_BROKERS", "KAFKA_BOOTSTRAP_SERVERS"),
            ),
            _TOPIC,
            _MESSAGE_FOR_EACH_STEP,
            Setting("client_id", "What it calls itself."),
            Setting(
                "producer_config",
                "Other settings of the library, by its own names, such as `sasl.password`.",
                "mapping",
                is_secret=True,
            ),
        ),
        extra="kafka",
    ),
    RecorderKind(
        "rabbitmq",
        "Messages",
        "Sends a message to RabbitMQ for everything that happens in a run.",
        settings=(
            Setting(
                "url",
                "The address of the server, with the login.",
                default="amqp://guest:guest@localhost:5672/",
                variables=("RABBITMQ_URL",),
                is_secret=True,
                schemes=("amqp", "amqps"),
                example="amqp://user:password@host:5672/",
            ),
            Setting("topic", "The queue, or the routing key where there is an `exchange`.", default="circuitry-runs"),
            _MESSAGE_FOR_EACH_STEP,
            Setting("exchange", "The exchange.", default_about="RabbitMQ's own, which sends to the queue `topic`"),
            Setting("exchange_type", "What kind of exchange it is.", default="direct"),
            Setting("durable", "The queue, or the exchange, is there after a restart.", "bool", default=False),
        ),
        extra="rabbitmq",
    ),
    RecorderKind(
        "nats",
        "Messages",
        "Sends a message to NATS for everything that happens in a run.",
        settings=(
            Setting(
                "url",
                "The address of the server, with the login.",
                default="nats://localhost:4222",
                variables=("NATS_URL",),
                is_secret=True,
                schemes=("nats", "tls", "ws", "wss"),
                example="nats://user:password@host:4222",
            ),
            _TOPIC,
            _MESSAGE_FOR_EACH_STEP,
        ),
        extra="nats",
    ),
    RecorderKind(
        "opentelemetry",
        "Logs, traces and numbers",
        "Sends a trace of each run, with a span for each step, to an OpenTelemetry collector.",
        settings=(
            Setting(
                "endpoint",
                "The address of the collector, without `/v1/traces`.",
                default_about="the spans are printed on the screen",
                variables=("OTEL_EXPORTER_OTLP_ENDPOINT",),
                is_secret=True,
                schemes=("http", "https"),
                example="http://localhost:4318",
            ),
            Setting(
                "service_name",
                "What the traces call Circuitry.",
                default="circuitry",
                variables=("OTEL_SERVICE_NAME",),
            ),
        ),
        extra="opentelemetry",
        setup="The other variables of OpenTelemetry (`OTEL_...`) count, too.",
    ),
    RecorderKind(
        "honeycomb",
        "Logs, traces and numbers",
        "Sends a trace of each run to Honeycomb.",
        settings=(
            Setting("api_key", "The key.", needed=True, variables=("HONEYCOMB_API_KEY",), is_secret=True),
            Setting("dataset", "The dataset.", default="circuitry", variables=("HONEYCOMB_DATASET",)),
            Setting(
                "api_host",
                "The address of Honeycomb, such as the one for Europe.",
                default="https://api.honeycomb.io",
                variables=("HONEYCOMB_API_HOST",),
                is_secret=True,
                schemes=("https", "http"),
                example="https://api.eu1.honeycomb.io",
            ),
        ),
        extra="honeycomb",
    ),
    RecorderKind(
        "sentry",
        "Logs, traces and numbers",
        "Tells Sentry when a run fails, with the steps that came before.",
        settings=(
            Setting(
                "url",
                "The address that Sentry shows for your project (its DSN).",
                needed=True,
                variables=("SENTRY_DSN",),
                is_secret=True,
                schemes=("https", "http"),
                example="https://key@o0.ingest.sentry.io/0",
                old_names=("dsn",),
            ),
        ),
        extra="sentry",
        only_once="Sentry's library has one address for the whole program",
    ),
    RecorderKind(
        "datadog",
        "Logs, traces and numbers",
        "Counts runs, steps and tokens in Datadog, through the agent on the same computer.",
        settings=(
            Setting("api_key", "The key.", needed=True, variables=("DD_API_KEY",), is_secret=True),
            Setting("app_key", "The key of the application.", variables=("DD_APP_KEY",), is_secret=True),
        ),
        extra="datadog",
        only_once="Datadog's library has one key for the whole program",
    ),
    RecorderKind(
        "prometheus",
        "Logs, traces and numbers",
        "Counts runs, steps and tokens for Prometheus.",
        settings=(
            Setting(
                "pushgateway",
                "The Pushgateway that gets the numbers at the end of a run.",
                default_about="they stay in the program, for one that embeds Circuitry",
                variables=("PROMETHEUS_PUSHGATEWAY",),
                is_secret=True,
                schemes=("http", "https"),
                is_bare=True,
                example="http://host:9091",
            ),
            Setting("job", "What the numbers are sent as.", default="circuitry", variables=("PROMETHEUS_JOB",)),
        ),
        extra="prometheus",
    ),
    RecorderKind(
        "cloudwatch",
        "Logs, traces and numbers",
        "Writes a line to CloudWatch Logs for everything that happens in a run.",
        settings=(
            Setting("log_group", "The log group.", needed=True, variables=("CLOUDWATCH_LOG_GROUP",)),
            Setting(
                "log_stream", "The log stream.", default_about="one for each run, `circuitry-<run id>`"
            ),
            Setting(
                "region",
                "The region of AWS.",
                default_about="the one of your login",
                variables=("CLOUDWATCH_REGION",),
            ),
        ),
        extra="cloudwatch",
        setup="The log group has to be there. It logs in as AWS's own tools do.",
    ),
    RecorderKind(
        "loki",
        "Logs, traces and numbers",
        "Writes a line to Grafana Loki for everything that happens in a run.",
        settings=(
            Setting(
                "url",
                "The address of the server.",
                needed=True,
                variables=("LOKI_URL",),
                is_secret=True,
                schemes=("http", "https"),
                example="http://host:3100",
            ),
            *_login("LOKI", or_in="url"),
            Setting("labels", "More labels for each line.", "mapping"),
        ),
        extra="loki",
    ),
)

#: Every kind of recorder that comes with Circuitry, by its name.
KINDS: dict[str, RecorderKind] = {kind.name: kind for kind in _ALL}


def same_name(name: str) -> str:
    """*name* as :data:`KINDS` has it: upper and lower case, ``-`` and ``_``, are the same."""
    return name.strip().lower().replace("-", "_")


def kind_called(name: str) -> RecorderKind | None:
    """The kind with this name."""
    return KINDS.get(same_name(name))


def kind_of_module(plugin_id: str) -> RecorderKind | None:
    """The kind whose module the old form names: ``circuitry.runtime_plugins.sqlite``,
    with or without a ``:name`` of something in it."""
    module = plugin_id.strip().partition(":")[0]
    return next((kind for kind in _ALL if kind.module == module), None)


def kinds_by_group() -> Iterator[tuple[str, list[RecorderKind]]]:
    for group in GROUPS:
        yield group, [kind for kind in _ALL if kind.group == group]


def is_enabled(wanted: str, enabled: list[str] | None) -> bool:
    """Whether the list ``enabled_plugins`` lets *wanted* be loaded: a kind, or a module.
    The list can have either for the same recorder. ``None`` is no list: all may be."""
    if enabled is None or wanted in enabled:
        return True
    kind = kind_of_module(wanted) or kind_called(wanted)
    return kind is not None and any(
        kind in (kind_of_module(name), kind_called(name)) for name in enabled
    )
