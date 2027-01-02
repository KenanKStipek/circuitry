//! `recorders/kinds.py`: what the recorders that come with Circuitry are called. electricity has
//! none of them, but it has to know which ones a config lists: a document that names one of
//! those is refused, and one that the config doesn't list is skipped with a warning.

use electricity_value::pycompat::py_strip;

/// `recorders/kinds.py::KINDS`. The golden case `a_config_lists_every_recorder_by_its_kind`
/// has all of them, from Circuitry's own table.
const KINDS: [&str; 31] = [
    "jsonl",
    "sqlite",
    "duckdb",
    "postgres",
    "cockroachdb",
    "mysql",
    "mssql",
    "clickhouse",
    "surrealdb",
    "mongodb",
    "couchdb",
    "firestore",
    "elasticsearch",
    "opensearch",
    "redis",
    "memcached",
    "dynamodb",
    "s3",
    "gcs",
    "azure_blob",
    "r2",
    "kafka",
    "rabbitmq",
    "nats",
    "opentelemetry",
    "honeycomb",
    "sentry",
    "datadog",
    "prometheus",
    "cloudwatch",
    "loki",
];

/// `kind_of_module`: the kind whose module the old form names, with or without a `:name`.
fn kind_of_module(plugin_id: &str) -> Option<&'static str> {
    let module = py_strip(plugin_id).split(':').next()?;
    let file = module.strip_prefix("circuitry.runtime_plugins.")?;
    KINDS.into_iter().find(|kind| match *kind {
        "jsonl" => file == "jsonl_file",
        kind => file == kind,
    })
}

/// `kind_called`: upper and lower case, `-` and `_`, are the same.
fn kind_called(name: &str) -> Option<&'static str> {
    let name = py_strip(name).to_lowercase().replace('-', "_");
    KINDS.into_iter().find(|kind| *kind == name)
}

/// `is_enabled`: whether *listed* lets *wanted* be loaded. Either can be a kind or a module.
pub(crate) fn is_enabled(wanted: &str, listed: &[&str]) -> bool {
    let kind_of = |name| kind_of_module(name).or_else(|| kind_called(name));
    listed.contains(&wanted)
        || kind_of(wanted).is_some_and(|kind| listed.iter().any(|it| kind_of(it) == Some(kind)))
}
