# The old form of recorders

What writes your runs down is a recorder, and [Recorders](recorders.md) is the page about them. They were called runtime plugins before, and the config named the Python module of each one, in up to three places:

```json
{
  "plugins": ["circuitry.runtime_plugins.sqlite"],
  "enabled_plugins": ["circuitry.runtime_plugins.sqlite"],
  "runtime": {"runtime_plugins": {"sqlite": {"db_path": "runs.db"}}}
}
```

Now it is one:

```json
{"runtime": {"record_to": [{"kind": "sqlite", "path": "runs.db"}]}}
```

The old form goes on working. A run and `cof check` say once for each config or document what to write in its place, and `cof check --json` has the change of a document as a fix.

What is different in the new form:

- **What stands in the entry counts before the environment variable.** In the old form, the variable counts first.
- **Some settings have a new name:** `db_path` is `path`, and `dsn`, `uri` and `connection_string` are `url`. The old names go on working, in both forms.
- **Two recorders have a new name:** `jsonl-file` is `jsonl`, and `azure-blob` is `azure_blob`.
- **A mistake is said before the run**, and not after it.
- **The same kind can be there twice.**

If both forms name the same recorder, it records once, with the settings in `record_to`, and a warning says so.

`enabled_plugins` isn't old: it is the list of what may be loaded, for both forms. You need it only to forbid everything else. An entry in it can be a kind, such as `sqlite`, or a module.
