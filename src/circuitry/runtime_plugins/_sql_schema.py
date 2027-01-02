"""B-prime schema for SQL persistence runtime plugins.

Two tables form the persistence model shared by all SQL stores
(sqlite, postgres, mysql, duckdb, mssql, cockroachdb, clickhouse):

  * ``runs`` — one row per orchestration run, indexed by ``run_id``.
    ``inputs`` holds the captured ``{{user_*}}`` keys as a single JSON
    blob; orchestrations are reconstructible from
    ``inputs + effect_results`` so no full-state column is needed.

  * ``effect_results`` — one row per effect result. ``state_path`` is
    the canonical dotted path; ``parent_path`` and ``iteration_index``
    let queries reconstruct dynamic / loop structure without parsing
    strings.

The ``raw`` column stores the largest data (full provider responses
or full tool raw output). It defaults ``true`` in dev and ``false``
in prod/test to control storage cost; per-plugin config overrides.

Per-dialect SQL adjustments (autoincrement keyword, JSON column type,
parameter placeholder) live on :class:`SqlDialect`. The DDL builders
below render the schema with the appropriate substitutions.
"""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime, timezone


@dataclass(frozen=True)
class SqlDialect:
    """SQL flavour parameters that vary across stores.

    Attributes:
        autoincrement: column definition fragment for the ``effect_results.id``
            primary key (e.g. ``"INTEGER PRIMARY KEY AUTOINCREMENT"`` for
            sqlite, ``"BIGSERIAL PRIMARY KEY"`` for postgres).
        json_type: column type for ``inputs`` / ``value`` / ``raw``
            (e.g. ``"TEXT"`` for sqlite, ``"JSONB"`` for postgres).
        timestamp_type: column type for ``started_at`` / ``ended_at``.
        placeholder: parameter binding marker (``"?"`` for sqlite/duckdb,
            ``"%s"`` for postgres).
        pre_ddl: optional statements run before the table DDL — e.g.
            DuckDB needs ``CREATE SEQUENCE`` before the auto-increment
            column references it via ``DEFAULT nextval(...)``.
        key_type: column type for ``run_id``, which has to be one that a key
            can have.
        text_type: column type for every other text.
        creates: how the statement for a table begins that does nothing if the
            table is there.
        inline_indexes: the indexes as a part of the table, for a store that has
            no ``CREATE INDEX IF NOT EXISTS``.
        has_zones: whether a timestamp can be a text with its offset
            (``...+00:00``). Otherwise the driver gets a ``datetime`` in UTC.
    """

    autoincrement: str
    json_type: str
    timestamp_type: str
    placeholder: str
    pre_ddl: tuple[str, ...] = ()
    key_type: str = "TEXT"
    text_type: str = "TEXT"
    creates: str = "CREATE TABLE IF NOT EXISTS {table}"
    inline_indexes: tuple[str, ...] = ()
    has_zones: bool = True

    def timestamp(self, iso: str) -> str | datetime:
        """*iso* as the driver takes it."""
        if self.has_zones:
            return iso
        read = datetime.fromisoformat(iso.replace("Z", "+00:00"))
        return read.astimezone(timezone.utc).replace(tzinfo=None) if read.tzinfo else read


SQLITE = SqlDialect(
    autoincrement="INTEGER PRIMARY KEY AUTOINCREMENT",
    json_type="TEXT",
    timestamp_type="TEXT",
    placeholder="?",
)


POSTGRES = SqlDialect(
    autoincrement="BIGSERIAL PRIMARY KEY",
    json_type="JSONB",
    timestamp_type="TIMESTAMPTZ",
    placeholder="%s",
)


# CockroachDB is wire-compatible with PostgreSQL — same dialect.
COCKROACHDB = POSTGRES


MYSQL = SqlDialect(
    autoincrement="BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY",
    json_type="JSON",
    timestamp_type="DATETIME(6)",
    placeholder="%s",
    key_type="VARCHAR(255)",
    text_type="MEDIUMTEXT",
    inline_indexes=(
        "INDEX idx_effect_results_run (run_id)",
        "INDEX idx_effect_results_path (state_path(191))",
    ),
    has_zones=False,
)


# DuckDB lacks AUTOINCREMENT but supports implicit ROWID; using
# ``BIGINT PRIMARY KEY DEFAULT nextval('seq')`` requires a separate
# CREATE SEQUENCE. The simplest portable approach is to lean on
# DuckDB's ``DEFAULT`` for sequences via the embedded
# ``next_unique_id()`` builtin; in practice we use a pre-assigned
# uuid-style id from the application side (here: just an INTEGER PK
# without auto-increment, populated by the writer if needed). For the
# current B-prime use case, we let DuckDB auto-assign a ROWID and let
# the JDBC-style INTEGER PK be NULL-able since each row has a unique
# (run_id, state_path) tuple.
DUCKDB = SqlDialect(
    autoincrement="BIGINT PRIMARY KEY DEFAULT nextval('effect_results_id_seq')",
    json_type="JSON",
    timestamp_type="TIMESTAMP",
    placeholder="?",
    pre_ddl=("CREATE SEQUENCE IF NOT EXISTS effect_results_id_seq",),
)


MSSQL = SqlDialect(
    # SQL Server: IDENTITY(1,1) for auto-increment; NVARCHAR(MAX) for
    # JSON-as-string (SQL Server has JSON functions but no JSON column
    # type until 2025). DATETIME2 for timestamps.
    autoincrement="BIGINT IDENTITY(1,1) PRIMARY KEY",
    json_type="NVARCHAR(MAX)",
    timestamp_type="DATETIME2",
    placeholder="?",
    key_type="NVARCHAR(255)",
    text_type="NVARCHAR(MAX)",
    creates="IF OBJECT_ID(N'{table}', N'U') IS NULL CREATE TABLE {table}",
    # (A text as long as a path can be has no index there.)
    inline_indexes=("INDEX idx_effect_results_run (run_id)",),
    has_zones=False,
)


# ClickHouse uses MergeTree engines and lacks traditional autoincrement.
# Its plugin file does not use the shared DDL builders — kept here for
# documentation and consistency with the other dialect references.
CLICKHOUSE = SqlDialect(
    autoincrement="UInt64",  # plugin-supplied; not a DB-managed sequence
    json_type="String",  # JSON-encoded text; ClickHouse has a JSON type
                          # in newer versions but MergeTree storage is
                          # simpler with String for portability.
    timestamp_type="DateTime64(3)",
    placeholder="%s",  # clickhouse-connect uses %s-style positional binding
)


def runs_ddl(dialect: SqlDialect) -> str:
    return (
        f"{dialect.creates.format(table='runs')} (\n"
        f"  run_id {dialect.key_type} PRIMARY KEY,\n"
        f"  orchestration_path {dialect.text_type} NOT NULL,\n"
        f"  status {dialect.text_type} NOT NULL,\n"
        f"  started_at {dialect.timestamp_type} NOT NULL,\n"
        f"  ended_at {dialect.timestamp_type},\n"
        f"  error {dialect.text_type},\n"
        f"  inputs {dialect.json_type}\n"
        ")"
    )


def effect_results_ddl(dialect: SqlDialect) -> str:
    indexes = "".join(f",\n  {index}" for index in dialect.inline_indexes)
    return (
        f"{dialect.creates.format(table='effect_results')} (\n"
        f"  id {dialect.autoincrement},\n"
        f"  run_id {dialect.key_type} NOT NULL REFERENCES runs(run_id),\n"
        f"  state_path {dialect.text_type} NOT NULL,\n"
        f"  effect_name {dialect.text_type} NOT NULL,\n"
        f"  effect_type {dialect.text_type} NOT NULL,\n"
        f"  parent_path {dialect.text_type},\n"
        "  iteration_index INTEGER,\n"
        f"  value {dialect.json_type},\n"
        f"  raw {dialect.json_type},\n"
        "  tokens_sent INTEGER,\n"
        "  tokens_received INTEGER,\n"
        f"  started_at {dialect.timestamp_type} NOT NULL,\n"
        f"  ended_at {dialect.timestamp_type} NOT NULL,\n"
        f"  status {dialect.text_type} NOT NULL,\n"
        f"  error {dialect.text_type}{indexes}\n"
        ")"
    )


#: For a store whose table hasn't them in it: :attr:`SqlDialect.inline_indexes`.
INDEX_DDL = (
    (
        "CREATE INDEX IF NOT EXISTS idx_effect_results_run "
        "ON effect_results (run_id)"
    ),
    (
        "CREATE INDEX IF NOT EXISTS idx_effect_results_path "
        "ON effect_results (state_path)"
    ),
)


def parse_effect_path(state_path: str) -> tuple[str, str | None, int | None, str]:
    """Decompose a canonical effect path into ``(effect_name, parent_path,
    iteration_index, effect_type_hint)``.

    Examples:
      ``"prime.greet"`` → ``("greet", "prime", None, "")``
      ``"prime.my_loop.iter_3.handle"`` → ``("handle", "prime.my_loop.iter_3", 3, "")``
      ``"prime"`` → ``("prime", None, None, "")``

    The ``effect_type_hint`` is always empty here — the type comes from
    the runtime plugin, not the path. Returned for future extension.
    """
    if not state_path:
        return ("", None, None, "")
    parts = state_path.split(".")
    name = parts[-1]
    parent = ".".join(parts[:-1]) if len(parts) > 1 else None
    iter_index: int | None = None
    # parent ends with iter_N when we're inside a loop body.
    if parent:
        last_segment = parent.split(".")[-1]
        if last_segment.startswith("iter_"):
            try:
                iter_index = int(last_segment[len("iter_") :])
            except ValueError:
                iter_index = None
    return (name, parent, iter_index, "")


def default_store_raw(environment: str) -> bool:
    """``true`` in dev, ``false`` elsewhere — per spec defaults."""
    return environment == "dev"
