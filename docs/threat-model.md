# Threat Model

This document describes the attack surfaces of the Circuitry framework, the
mitigations in place, and the threats Circuitry deliberately does not defend
against. It is intentionally narrow: it covers the framework, not user-authored
orchestrations or model behavior. Reports of issues outside this scope should
go to the upstream maintainers (the model provider, the user's plugin author,
the user themselves).

For private vulnerability disclosure, see [`SECURITY.md`](../SECURITY.md).

---

## Privacy & telemetry

Circuitry **collects no telemetry**. There is no opt-in or opt-out toggle —
the code does not emit usage events, crash reports, model identifiers, or
network beacons of any kind. The only outbound traffic Circuitry initiates is
to:

- the configured LLM adapter — every compiled-in adapter (`cof list --extensions`), not just Ollama/OpenAI/Anthropic/LiteLLM
- whichever tool plugin an orchestration's `tool:` effects configure, when that plugin reaches the network or a local binary (not just ComfyUI/ffmpeg — see `docs/plugins/` and `src/circuitry/plugins/` for the full set)
- the shared-library service when `cof fetch`/`cof run-library` is invoked
  with a configured library URL
- the configured persistence backend (`jsonl-file`, `mongodb`, `postgres`, or `sqlite`) when configured
- any runtime plugin you enable (observability exporters such as Sentry, Datadog,
  Honeycomb, Loki or CloudWatch, and the persistence and pub/sub plugins such as
  S3, GCS or Redis): each sends run data to the service it names, and only once
  enabled. See [`runtime-plugins.md`](./runtime-plugins.md)
- the library sources you configure, when `cof library refresh` fetches them
  (for example a GitHub source)

Users can audit this themselves with a sniffer; the framework itself adds no
hidden network calls.

---

## In-scope attack surfaces

### 1. Inline orchestration execution (`use(inline:)`)

The `use` effect can execute orchestration YAML produced at runtime — for
example, YAML rendered from a template, or YAML emitted by a previous LLM
call. This is intentional (it enables LLM-generated plans), but it is the
single most powerful primitive in the framework.

**Mitigation.** Inline YAML is validated against the orchestration JSON
Schema by default. The gate is `UseEffect._load_child_orch`'s own check of
`self.defn.validate`, in
[`src/circuitry/core/use.py`](../src/circuitry/core/use.py), and runs
unconditionally unless the orchestration sets `validate: false` on the `use`
effect. The validator is `_validate_inline_yaml`, in the same file.

**Residual risk.** A user who explicitly opts out (`validate: false`) bypasses
the schema check. Schema validation also does not protect against
*semantically* malicious orchestrations — for example, a `use(inline:)` that
references an attacker-controlled bundled tool plugin path. A model that
is jailbroken into emitting `validate: false` could escape this gate.

**Recommendation.** Never set `validate: false` for inline YAML produced by
an LLM unless you have an out-of-band check (e.g. a downstream `if` that
allow-lists the operations). Treat `use(inline:)` like `eval()` — keep it
on a tight leash.

### 2. Tool plugin shell-out

The bundled `ffmpeg` and `comfyui` plugins shell out to external binaries
(`ffmpeg`) or HTTP services (ComfyUI). Both take user-supplied parameters
and are therefore an injection surface.

**Mitigation — ffmpeg.** `FfmpegPlugin.execute`, in
[`src/circuitry/plugins/ffmpeg.py`](../src/circuitry/plugins/ffmpeg.py),
passes all arguments as a list to `core/cancellation.py::run_tracked`
(no shell). File path
arguments and CLI scalars go through `_check_safe()`, in the same file,
which rejects shell metacharacters even though the no-shell invocation
already prevents expansion. Drawtext text values go through
`_escape_drawtext_text()`, also in the same file — text is wrapped in
double quotes inside the filter graph; colons and apostrophes are safe
because no shell layer interprets them.

**Mitigation — ComfyUI.** Image-path parameters go through
`_validate_image_path()` and image-directory parameters go through
`_validate_image_dir()`, both in
[`src/circuitry/plugins/comfyui.py`](../src/circuitry/plugins/comfyui.py).
These reject paths escaping the configured working area. The HTTP transport
also goes through `core/cancellation.py::run_tracked` with a list of
arguments — no shell — and goes through the same
[`circuitry/curl_support.py`](../src/circuitry/curl_support.py) plumbing
described below, so its workflow payload (which embeds the rendered prompt)
never lands on the curl command line either.

**Mitigation — shell.** The `shell` plugin runs one binary from an allowlist
(tiny and read-only by default) with no shell layer (`shell=False`,
shell-meta characters rejected in args). A document's own `params` may
widen the allowlist per-effect, but only from a literal, unrendered list —
never `params_json` (runtime-built via `#203`, can carry model-generated
content) and never a list entry that is still a Mustache tag — both are a
hard error rather than silently accepted. This is the *author's own*
document's own widening; a document produced while the run executes — a
reflector's plan, a `use` whose `inline:` is rendered from state, or a
decomposition plan — is narrower still, since its own `allowed_commands`
can look exactly as literal as an author's own: see
[Section 11](#11-generated-documents). A host may additionally pin
`runtime.plugins.shell.allowed_commands` in config; when set, the effective
allowlist is that pin intersected with the effect's own list, so a *limited*
document can only narrow it further, never widen it past the host's pin. The
pin is a ceiling even for a *trusted* document (see
[Section 6](#6-host-settings-versus-orchestration-documents)): unlike every
other `runtime.plugins`/`runtime.adapters` key, which a trusted document's
own value overrides key by key, its `runtime.plugins.shell.allowed_commands`
intersects with the host's pin rather than replacing it — the host's
allowlist is the one thing no document, trusted or not, can widen.
Implementation: [`src/circuitry/plugins/shell.py`](../src/circuitry/plugins/shell.py),
[`src/circuitry/core/tool.py`](../src/circuitry/core/tool.py) (the
`params_json`/templated rejection).

**The `agent` tool is not sandboxed.** It runs a whole pi or Claude Code
session with the user's own permissions: the agent can edit or delete any
file the user can, run any program and reach the network, and its `cwd` is
where it starts, not a boundary. The narrowing is the engine's own
tool lists — pi's `--tools`/`--exclude-tools`; for Claude Code, `--tools`
(an allowlist, its entries also pre-approved with `--allowedTools`) under
`--permission-mode dontAsk` by default, where a specifier such as
`Bash(pytest:*)` limits its tool only in that mode, and `--disallowedTools`,
a hard deny in every mode — and, unlike `shell`'s allowlist, those params
may be templated or come from `params_json`. `extra_args` come after these
flags, so one of them (`--tools`, `--permission-mode`, `--setting-sources`) can
override them and widen the session. A Claude Code session also
ignores its repository's own settings (hooks, the API key helper, project MCP
servers) unless `trust_project_settings` is set, and gets the repository
root's `CLAUDE.md` appended to its prompt; without `tools`, Claude Code's own
default mode (`auto`) decides which calls run. Circuitry therefore tags `agent` with the `shell`,
`fs-write` and `network` capabilities, so a document that is not the
user's own needs the same consent to run one as to run `shell` (see
[Section 9](#9-capability-consent-for-a-document-that-is-not-the-users-own)),
and `enabled_tools` can leave it out altogether. Like the coding-agent
adapters below, it passes no credential and keeps the prompt off argv.
Implementation: [`src/circuitry/plugins/agent.py`](../src/circuitry/plugins/agent.py);
user-facing detail in [`docs/plugins/agent.md`](plugins/agent.md).

**Residual risk.** A user-authored plugin not bundled with Circuitry has no
forced sandbox and can do whatever Python lets it do. The `ToolPlugin`
Protocol is contract, not enforcement. Users who load third-party plugins
should treat them like any other dependency: read the code first.

### 3. Credential handling

Adapter credentials (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, etc.) are read
from the process environment by each adapter. The reads happen at adapter
instantiation, so a missing key fails loudly with a hint instead of silently
sending an unauthenticated request.

**Mitigation — curl never puts a secret, a URL, or a body on its own
command line.** Every curl-based adapter (`openai`, `anthropic`, `ollama`,
`replicate`, `watsonx` — including its IAM token exchange — and the ~20
providers that share transport via
[`adapters/_openai_compat.py`](../src/circuitry/adapters/_openai_compat.py))
and most of each curl-based tool plugin's calls (`comfyui`'s JSON calls,
`web_search`, `weather`) shell out through
[`circuitry/curl_support.py`](../src/circuitry/curl_support.py)'s
`run_curl()`, which always passes `-q` first (so a local user's
`~/.curlrc` can't silently redirect output or inject a proxy), sends the
JSON request body on stdin via `--data-binary @-` instead of `-d` on argv
(this also removes Linux's 128 KiB-per-argument ceiling for a large prompt
or base64 image), and sends the URL and every header — `Authorization`,
`x-api-key`, any provider-specific credential header, a query-string
credential such as `web_search`'s `extra_params`, `user:pass@` in a
configured `base_url` — through a `--config` file rather than argv or
`-H`. On POSIX that file travels through an inherited pipe file descriptor
(`--config /dev/fd/<n>`), never a temp file; Windows has no such fd, so
there it's a file written to the per-user temp directory (`%TEMP%`,
private to the user by default ACL) and removed in a `finally` once curl
is done with it. Argv carries no request data at all, so nothing from this
source is ever visible in `ps` for the duration of the call. `comfyui`'s
image fetch (`_curl_bytes`), its one multipart upload (`_upload_image`,
`-F image=@<path>` — the local file path, not its contents, on argv) and
its `check()` HEAD probe call curl directly rather than through
`run_curl()`, since none of the three sends a JSON body or a header that
needs to stay off argv; all three still pass `-q` first. Their target URL
is built from `base_url`, which is operator-configured (ComfyUI behind an
authenticating proxy, say) and so can itself carry `user:pass@` — unlike
the other curl-based adapters/plugins above, these three calls don't route
that case off argv.

**Coding-agent CLI adapters (`pi`, `claude_code`) pass no credential at
all.** They run the configured CLI binary, which authenticates with its
own login. The prompt goes on stdin (`claude_code`) or in a file inside a
fresh temporary directory, private to the user and removed after the call
(`pi`) — never on argv. The child's environment drops `ANTHROPIC_API_KEY`
and `ANTHROPIC_AUTH_TOKEN` by default (`unset_env`), so a key exported for
another adapter is not handed to the CLI. `claude_code` passes
`--strict-mcp-config`, because `--tools ""` turns off only Claude Code's
built-in tools: without it, MCP servers from the user's Claude Code config
or a project `.mcp.json` would start and their tools would be offered to
the model. Claude Code also acts on a prompt's text itself: it attaches a
file that the text mentions as `@path`, with every tool off, and runs a
command or skill that it starts with. Prompts often hold somebody else's
text, so both adapters set `CLAUDE_CODE_DISABLE_ATTACHMENTS=1` (pi can be
running a Claude Code of its own) and `claude_code` passes
`--disable-slash-commands`. Which binary runs is
`runtime.adapters.<name>.binary`, a host setting a limited document cannot
set (see [What a document can set](guidebook/12-trust.md#the-settings-in-a-document)).
An alias of either adapter (`runtime.adapters.<alias>.adapter`) can add
variables to that child's environment (`env`), for instance a config
directory that selects another login. An alias's target is not limited to
`claude_code`/`pi` — it can name any adapter except `host_claude` (supplied
at run time by `circuitry-mcp`, never built from config), so the same
boundary covers an alias of, say, `openai` pointed at a different
`base_url`. That is the same host-setting boundary: a limited document
cannot define or retarget an alias, and `env` values are blanked in the
saved `effective_settings` and kept out of events, logs, error messages
and the "Applied host settings" notice. With `enabled_adapters` set, a
document — trusted or not — cannot define or retarget an adapter alias at
all, even one already on the allowlist: without that rule, a trusted
document could point an allowlisted alias at an adapter the allowlist
doesn't list, such as `openai` with its own credential.

**`api_key_env` is config-only, regardless of `enabled_adapters`.** Any
keyed adapter's own block — built-in or alias — accepts an
`api_key_env`, naming the environment variable it reads its credential
from in place of the provider's default (`runtime.adapters.<name>
.api_key_env`). This is honoured only from config: a document's own
attempt to set it is always ignored, with a warning, whether or not
`enabled_adapters` is set, and whether or not the document is otherwise
trusted — unlike the alias-retarget rule above, there is no case in
which a document chooses it. The reason is narrower than the alias rule
but just as direct: a document run by path can already set `base_url`,
pointing a request at any host it names; if it could also choose
`api_key_env`, it could send any environment variable the host
process can read — a GitHub token, a cloud credential, anything, not
just that provider's own key — as the Bearer value to a URL the
document itself controls. Keeping the choice of *which* variable a
config-only decision means a document can at most misuse a key the
host already intended that adapter to send.

**A search service's key goes only to that service.** `web_search` reads
`BRAVE_API_KEY`, `TAVILY_API_KEY` and `EXA_API_KEY` from the environment, and an
effect that names one of these engines and a `base_url` is refused. Where one of
them is (`runtime.plugins.web_search.<engine>`) is honoured only from config: in a
document's own `runtime:` block it is ignored with a warning, trusted or not, and
no document can clear what config says
(`cli/effective_settings.py::_strip_document_search_services`). A redirect is
never followed, so no key travels with one. A `base_url` without an `engine` is
asked without any key.

**Mitigation — error masking.** Every curl failure raises through
[`circuitry/curl_support.py`](../src/circuitry/curl_support.py)'s
`curl_failure_message()`, which never echoes the curl command line — the
one place a secret could otherwise have leaked before the mitigation
above — and instead reports the adapter/plugin name, model (adapters
only), target URL (userinfo stripped, credential-like query parameters
such as a search API key masked) and a parsed form of the provider's error
body. Credential values passed on the request are also stripped from that
body/stderr text as a second layer, in case a provider ever echoes back
what it was sent, and any URL found embedded in the body (another
endpoint a provider's own error text names, say) has its userinfo
stripped too. `meta.error` and `meta.fallback_attempts[].error`, which
land in run state on every prompt failure, are additionally passed through
the redaction helper (below) before being stored.

**Mitigation — state serialization.** The `runtime.effective_settings`
snapshot embedded in run state (and surfaced via `--out`, `--json`,
`--live-state`, and the `~/.config/circuitry/last-run.json` replay file)
goes through a centralized redaction helper before being written. A
document's own templates can read that snapshot, and no helper can know every
way a secret is written (an MCP server's address can hold its key in the
path), so in the run of a limited document from a library it holds only the
settings that such a document may set itself, and of the user's profile not
where runs are saved (`out`, `persistence`). The
helper deny-lists keys matching `api_key`, `token`, `password`, `secret`,
`bearer`, and `authorization` (case-insensitive, with snake/kebab/dot
suffixes). A string value under a URL key (`url`, `base_url`, `api_base`,
`endpoint`, `expo_url`, `proxy`, any key ending in `_url` or `_proxy`, at
any depth) gets the shared URL rule regardless of its shape: userinfo in
the authority, or behind a `/` when a `:` precedes the later `@`, is cut
and marked with `***REDACTED***@` rather than removed outright (so a
reader can see a credential was there), and a credential-like query
parameter (`api_key`, `token`, ...) is masked the same way — with nothing
else about the URL touched (no re-encoding, no case change). Any other
string value is redacted only when it looks like a JWT, a common vendor
key shape (`sk-…`, `ghp_…`, `xox?-…`), or a URL carrying both a scheme
and an `@` in its authority; an email address, a pinned model id, compact
JSON, a `mailto:` link or a multi-line body with a link inside it is left
untouched, the same as every other ordinary value.
Implementation:
[`src/circuitry/cli/redaction.py`](../src/circuitry/cli/redaction.py) and
[`src/circuitry/http_conventions.py`](../src/circuitry/http_conventions.py).

**Mitigation — `--last` env-var stash.** The `cof run -e KEY=VALUE` list is
also redacted before being written to `last-run.json`, and so are the values
of `--set`, by the names of the step and of the groups around it. If a previous run
included a redacted secret, `cof run --last` aborts loudly with guidance
rather than silently passing the redaction sentinel through as a literal
value.

**Residual risk.** The redaction helper is a deny-list, not a guarantee. A
user who passes an unusual secret-bearing key (e.g. `mySigningJwt` —
mixed-case, no separator, no canonical suffix) might slip through. The
recommended posture is unchanged: pass credentials via environment
variables, never via `-e` or `--set`, and never check a populated `config.json` into
a git repo.

### 4. Persistence backends

When `runtime.persistence` is configured, run snapshots are written to
SQLite or Postgres. The redaction step (above) runs before serialization,
so the persisted snapshot also has redacted credentials. The persistence
adapter trusts the configured connection string — Circuitry does not
sanitize it beyond the standard `redact()` URL-userinfo strip on the
*serialized* copy.

### 5. Shared-library fetch

`cof fetch` and `cof run-library` download orchestration assets from a
configured shared-library service. The fetched orchestration is loaded and
then validated against the JSON Schema before execution. There is no
signature verification today — anyone with write access to the shared
library can publish an asset. Treat shared-library assets the same way you
would treat any third-party orchestration: prefer fetching from a library
you control, or read the YAML before running it. [Section 9](#9-capability-consent-for-a-document-that-is-not-the-users-own)
covers the consent gate a `cof run-library` asset goes through before it can
do anything to this machine, read anything on it or reach the network.

### 6. Host settings versus orchestration documents

An orchestration document is not always the operator's own: `cof run-library`,
a library name served by a github or folder source, `use: ref:`, an MCP or REST
caller and a model-generated plan all run documents someone else wrote or
chose. Host settings (`config.json` layers and `CIRCUITRY_*` environment
variables) decide where an adapter sends prompts and credentials, which binary
or environment a tool plugin gets, which MCP server commands start, where state
is persisted and which Python modules are imported.

**The rule.** A file you run by path is trusted like a script you run:
`cof run ./my.yml`, `cof check` / `cof score` on a path, a local file picked
in the TUI's Run view, the SDK's `run_orchestration(orchestration_path=...)` /
`validate_orchestration` and scheduler jobs (unless a job, or the SDK call, sets
`trust_document=False`) apply the document's whole
`runtime:` block and `plugins:` list — unless that path resolves (symlinks
followed) inside a refreshable (e.g. `github`) library source's own cache
directory: that is fetched content regardless of what string named it, the
same content a bare library-name run already limits, so it stays limited
too (#343), on every surface built on `runtime_shim.run` (CLI, TUI, SDK, MCP,
REST) and on `cof check` / `validate_orchestration`'s own report of what a
run would do, and a `cof run <path> --resume <run-id>` lookup of the
document's `runtime.persistence` backend. A fetched, library, generated or
tool-chosen document is limited: `cof run <library name>`, `cof run-library`,
`run_shared_orchestration`, the MCP `run_orchestration` / `validate_orchestration`
tools, the REST trigger and the TUI Library view's "run this entry" (bundled,
folder or github source alike) cannot change host settings. The TUI Chat
view's "run it now" hand-off is limited too, even once the draft is saved to
disk: the document is still what the model just generated, not something you
named by path. Save it, then run that same file with `cof run f.yml` or pick
it from the Run view's local-file list, and it trusts like any other local
file. `cof fetch` followed by `cof run ./fetched.yml` is running the file by
path, so read a fetched file before you run it that way — unless the saved
copy's path itself happens to land inside a configured source's cache
directory, which stays limited for the reason above.

**Mitigation.** A limited document's `runtime:` block contributes only the
author-level keys in `ORCHESTRATION_RUNTIME_KEYS` — `runtime.complexity`,
`runtime.limits` (which can only lower the host's) and `runtime.state`. Every other key (`adapters`, `plugins`, `persistence`,
`library`, `mcp`, unknown keys) is dropped from the effective settings, with
one warning per key in `cof run` (stderr) and `cof check` output, and its
top-level `plugins:` list only loads runtime-plugin modules config already
lists in `plugins` or `enabled_plugins`. A trusted document that applies host
settings is announced: `cof run` (stderr) and `cof check` print one line,
`Applied host settings from <file>: ...`, naming the key paths (never values,
so no secret appears in it). A `use:` child runs on the parent's resolved
runtime and its own `runtime:` / `plugins:` keys are never read, whether the
parent is trusted or not; generated reflector and decompose plans never
contribute them either. Trust is an explicit input (`RunRequest.trust_document`,
default `False`), set only by the entry points above, so an internal or
programmatic caller that does not say otherwise is limited — and
`runtime_shim.effective_document_trust` overrides it back to `False` itself
when the resolved path is a library source's cache path (above), so a caller
that passes `trust_document=True` for a path it did not actually choose (the
SDK's default) cannot apply a fetched document's settings by believing it
owns the path. `run()`, `validate()` (so `cof check` and
`validate_orchestration` agree with what a run would do) and the CLI's
`--resume <run-id>` persistence lookup (which resolves before `run()` ever
sees the document) all go through this one function. Implementation:
[`src/circuitry/cli/effective_settings.py`](../src/circuitry/cli/effective_settings.py)
and [`src/circuitry/cli/runtime_shim.py`](../src/circuitry/cli/runtime_shim.py).

**Residual risk.** A path is trusted whoever wrote the file: a document
cloned with a repository or downloaded runs with full host authority once you
name it by path — including a document the TUI's Chat view generated, once
you save it and then run that saved file by path instead of through Chat's
own "run it now" hand-off. The notice makes that visible but does not stop
it. `trust_orchestration_runtime: true` in config (or
`CIRCUITRY_TRUST_ORCHESTRATION_RUNTIME=1`) extends trust to every document the
host runs, including library names, MCP and REST callers and everything
reachable through `use: ref:`. Enable it only on a host that runs nothing but
documents its operator wrote or has reviewed: any of them can then point an
adapter at its own server, which receives the prompts and the adapter's
credentials, change a tool's `binary` or `env`, add an MCP server command,
redirect persistence, or import Python. Within the boundary, a document
still uses whatever config allows — the adapters, tools and plugins config
enables — so the allowlists remain the way to narrow that. Because
`plugins`/`adapters` merge key by key rather than block by block, a trusted
document that sets only one field deep inside a block — an MCP server's
`command`/`url` under `plugins.mcp.servers.<name>`, say, or an adapter's
`base_url` — inherits the rest of that block (`env`, headers, credentials)
from the host rather than dropping it; this is the deep merge working as
intended for a trusted document, not a leak, but it means a trusted
document's endpoint choice can run against the host's existing credentials
for that block.

**Circuitry Studio asks where the engines don't.** There a document runs by a
click, so before its first run the Studio says what the user's own document
needs: the capabilities of [Section 9](#9-capability-consent-for-a-document-that-is-not-the-users-own)
and each setting of its `runtime:` and `plugins:` that `cof trust` would mark in
a project's config, with its value and the reason. A yes holds for what was
shown: another tool, or another value of the same setting, is asked about again.
A used document that isn't found, or that electricity can't read, is named too,
since `cof` may be able to run it. A setting that is only a limit
(`timeout_seconds`, `max_output_mb`) isn't asked about, nor what a `use:` child
sets, which no engine reads. A library document has the one consent that
`cof trust` and both engines share. The question protects a click, not the
engines: `cof run` and `electricity run` in a terminal trust the same file as
before.

### 7. Project config files

`circuitry.config.json` or `config.json` in the working directory is
discovered automatically, and a config file carries full host authority:
adapter endpoints (and so where prompts and credentials go), tool plugin
binaries and environments, MCP server commands, persistence targets, library
sources and runtime plugin imports. A cloned or downloaded repository can ship
one, so "run anything in this directory" would otherwise mean "apply settings
nobody reviewed".

**Mitigation.** A discovered project config applies only once the user has
trusted it with `cof trust`, which prints every setting the file makes and
flags the host-sensitive ones before asking. Trust is recorded in
`~/.config/circuitry/trusted.json` (created `0600` in a `0700` directory,
beside the global config, which is never rewritten) as the file's resolved
absolute path plus the SHA-256 of its contents, so any edit — or the same
contents at another path — needs trusting again. An untrusted or changed file
is skipped whole, with one warning naming the file and the `cof trust` command;
the run continues on the remaining layers and exit codes do not change.
`cof doctor` and the TUI show the file's trust state. The global config and a
file named with `--config` or `CIRCUITRY_CONFIG` are always trusted: the user
chose them. Implementation:
[`src/circuitry/cli/config_trust.py`](../src/circuitry/cli/config_trust.py).

**Residual risk.** `CIRCUITRY_TRUST_PROJECT_CONFIG=1` trusts every discovered
project config without a trust entry — the protection is off wherever it is
set. Use it only in CI jobs and containers whose checked-out repository is the
user's own, never in a shell profile. Trust is by content, not by review:
`cof trust --yes` records a file nobody read. Nothing stops a *trusted* file's
directory from also containing hostile orchestrations; trust covers the config
file only.

The global config and `.env` `cof setup` writes carry the same credential risk
on a shared machine: both are created mode `0600` in a `0700`
`~/.config/circuitry/` (tightening either file's mode if it already existed
looser from before this), and `cof doctor` warns if either is still group- or
world-readable. Every other file either engine creates in that directory is
`0600` the same way, whatever the umask — including the `--last`/`--resume
last` stash (`last-run.json`), which holds every `-e` and `--set` value of the most
recent run and is rewritten on every run: a sibling temp file, `0600` from
creation, renamed over the old one, so a reader never sees a half-written
file. An existing file or directory keeps its own mode; only the stash is
rewritten (and so tightened) every run. Implementation:
[`src/circuitry/cli/setup.py`](../src/circuitry/cli/setup.py),
[`src/circuitry/cli/app.py`](../src/circuitry/cli/app.py) (`_save_last_run`).

Every host entry point (the `cof` CLI, the TUI, the MCP server, the REST
trigger service) loads that one `.env` at startup — never a `.env` from the
working directory or a document's directory, and never automatically by the
SDK (`circuitry.api`), since an embedding program owns its own environment.
A variable already set in the real environment always wins. A file not
owned by the current user, or writable by group or others, is refused rather
than loaded, with one warning naming the file and `chmod 600`; a file merely
readable by group or others is still loaded, with the same warning. `cof
doctor` reports whether the file was loaded and the variable *names* it
supplied or skipped — never a value. Implementation:
[`src/circuitry/cli/config.py`](../src/circuitry/cli/config.py) (`load_user_env`).
(#348)

**A document in the working directory.** A relative `use: path:` leads to the
file beside the document that names it. A file of the same name in the working
directory can't take its place, and `cof check` and the run warn that there are
two (`core.use.two_files_warning`). Only where there is none beside the document
does the run take the one in the working directory, with the trust of the
document that names it. So in a folder where others can write, whoever puts a
file there can still stand in for one that is missing: run documents whose files
are all beside them, or name the others by an absolute path. (A library's
document takes a file of its own from either place first, see section 9.)

### 8. The REST trigger service

`circuitry.service.RestTriggerService` is a building block for embedding a
network-reachable trigger into a host's own HTTP stack ([Embedding](guidebook/19-embedding.md#issues-label-themselves)) — it is not a deployment
by itself, but a host that wires it up is exposing `orchestration_path`
to whoever can reach the endpoint.

**Mitigation.** A falsy `auth_token` no longer means "no check": construction
raises unless the embedder passes a token or explicitly opts out with
`allow_unauthenticated=True`, so there is no accidental open trigger from an
unset env var. Every request's `orchestration_path` is resolved
(a relative path against `orchestration_root`, an absolute one as given) and
must land inside `orchestration_root` — the service's working directory at
construction, or an explicit path — or the request is refused with a 400
before anything runs. A caller names a document and nothing that is written: a
request with an `out_path` is refused, because the state has keys of the caller's
choosing and could be a document or a configuration file wherever it lands. The
answer has the outputs of the document's interface and nothing else of the state.

`config=`, when the embedder omits it, is no longer a
bare, allowlist-open `CircuitryConfig()`: the service resolves the host
config the same way `cof run` would for a document under
`orchestration_root` (global config, then a project config discovered there
if trusted — §7's trust rules — then environment variables), so a host's
allowlists, `runtime.plugins.shell.allowed_commands` pin, and every other
host setting apply, and preflight — gated on a non-`None` config — always
runs for a non-dry-run request. An embedder that passes an explicit `config`
has that win outright. Implementation:
[`src/circuitry/service/rest.py`](../src/circuitry/service/rest.py).

**Residual risk.** `orchestration_root` confines *which file* a request can
name; the document it points to is otherwise limited the same way any
REST/MCP-reached document is (see §6 above). With `runtime.persistence`, a
snapshot has what the caller sent, and a `cof run` of the same file without a state
of its own starts from the newest one: give the service a backend or a table of its
own. A host that wires this up still
needs to choose its own transport-level protections (TLS, network ACLs) —
this class has none.

### 9. Capability consent for a document that is not the user's own

Section 6's trust rule decides whose *host settings* a document's
`runtime:`/`plugins:` can touch. It says nothing about the document's own
effects: before #275, a `cof run-library` asset or a `use: ref:` child ran
its `shell`/`python_eval`/filesystem-write/network tool effects exactly like
a document the operator wrote themselves — no prompt, no record that anyone
saw it coming.

**Mitigation.** Every bundled tool plugin is tagged, in the one place
(`circuitry.plugins.capabilities.PLUGIN_CAPABILITIES`, next to the plugin
registry so the tag can't drift from it), with what it can do to the host:
`shell` (runs an external binary with effect-supplied arguments — the
`shell` plugin and every "subprocess wrapper" in `circuitry.plugins.factory`),
`python_eval` (evaluates document-supplied Python, or loads a model or a
vector store from a local folder, which can hold some), `fs-write` (writes or
deletes an arbitrary local path without shelling out), `fs-read` (reads one),
`network` (reaches a remote host: the HTTP family, a cloud/SaaS SDK, a
DNS/ping-style probe, a download), and `env` (reads the process's
environment variables, where API keys live, or has one of those keys sent to an
address of the document's choice), and `ask` (asks the user a question, whose
answer the document then has). A few tools read a file only
when their params ask for it (`from_path`), and need `fs-read` only then.
A prompt that shows a model an image needs `fs-read` for a local one and
`network` for a URL: whoever runs the model fetches it, so whoever answers at
that address reads whatever the document put in it. The same goes for a
prompt's `params`, which reach the provider as they are and can hold messages,
tools or servers of the document's own: anything there beyond how to answer
needs `network`. A model that is a server's address (litellm has such) needs
`network` and `env`: that server is sent the prompt, and by some versions of
litellm the user's key as well (`huggingface/https://...` up to 1.61). litellm
also makes a host name out of a part of an AWS model's name, and sends AWS
credentials there; the adapter refuses a name with anything but a region in that
place, whoever wrote it (`adapters/litellm.py`). A `use: path:`
to a file outside the folder the document came in
(`library_sources.library_root`) needs `fs-read`, and so does a library entry
that is a link to a file in no library, or one whose name can come from a
`manifest.json` that is such a link. It is the same where nothing is there: a
document that ran without asking only then would know that. An `orchestration:`
with a plain name (no `..` in it, no whole path, and not the ending of a
document's file) is no path to a file of the user's: in such a document it is a
file of its own or a library entry, so it is asked about only as an entry is. A
name with a template in it isn't known before the run, and is looked at when its
step runs. A `config.json` in a library that is a link marks a project
(`library_root`) wherever it leads. Before the first run of a
document that did not come from the user's own disk — a
`cof run-library`/`run_shared_orchestration` asset, a remote (refreshable, e.g.
`github`) library source run by bare name (`cof run hub:entry`), or any
`use: ref:` child, reached from *any* document, trusted or not — the
capability gate works out, statically,
every capability the compiled document and its reachable `use` children need,
and gates it: an interactive `cof run`/`cof run-library` lists them and asks
y/N; anything else (MCP, REST, CI, no TTY) refuses outright, naming
`cof trust <document>` (extended by #275 to accept a document, not just a
project config) and the `--allow-capabilities shell,network,...`
scripted/CI escape hatch (never persisted, nor repeated by `cof run --last` — it
approves one run, not the document). A yes covers the document and all that it uses, as it was: its
prompt files, every file it names by `use: path:`, every library entry it
names (`use: ref:`, or the older `orchestration:` when that is no file here),
what those use in turn, and the profiles that came with it. It is recorded by a
digest over all of that and the names the document has for it
(`document_consent.approval_for`), in the same store `cof trust` keeps
project-config trust in (`~/.config/circuitry/trusted.json`, a different
top-level key), so when any of it changes, the document asks again. Circuitry's
own bundled entries are part of the program, and don't count. In a document of
the user's own, each library entry is asked about for itself, since the child
is still someone else's content. A plan a reflector or decomposition step
generates inside a consented document is held to a ceiling: the same
capability set already consented for the enclosing document, never its own
prompt. What such a document lets that plan use (`allow_tools`) counts among
what it needs, so it is asked about first.

The question comes from reading the document's text, and that text can hide
things from a reader: a child that skips the schema check, a template, a file
that changes. So the run doesn't rely on it. Every tool, prompt, image and
`use` child is checked against the ceiling when it is about to run, with the
values it runs with, whatever put it there. And in a document that may do
something because it was approved, a file or library entry that wasn't approved
with it, as it was, doesn't run, not even one that needs nothing itself: its
text could tell an approved step what to do. (One that only a template names is
such a file.) It runs where everything the document may do was given to this one
run (`--allow-capabilities`). A file of the document's own, beside it or else
from the working directory, goes before any of the user's, wherever that one is.
So a file of the user's is never taken for it, and what runs doesn't tell the
document whether they have one at the path that it names. A path to a file that
isn't its own gets one answer, whether the user has such a file or not. A path
that goes through a folder or link that is neither in the library's folder nor
above it is outside, wherever it comes back
(`../notes/../<its folder>/x.yml`, or `../notes/x.yml` where `notes` is a link to
that folder): the system follows it only where `notes` is there. It is asked
about also where the document names the same file by a path of its own. A link
with an absolute path that the library itself holds is the library's own if it
ends there, also through a link by which the user gets to that folder. An error that the document can read (`meta.error`) names none of the
user's libraries or MCP servers, and leaves out where their model provider or
another server from their settings is, and what a server's answer repeats of
that: the address can hold a key (`capability_gate.as_the_document_reads_it`;
the user finds the whole text with cof's `--verbose`). A `comfyui` image's `url`
is such an address, so a library document can't ask for it. What the user
approved for a library entry on its own doesn't count for a document that uses
it, or that one could run it with inputs of its own. `cof doctor --orch <path>
--generate`, which has the document's model say hello, needs the same consent.
Implementation:
[`src/circuitry/cli/document_consent.py`](../src/circuitry/cli/document_consent.py),
[`src/circuitry/capability_gate.py`](../src/circuitry/capability_gate.py),
[`src/circuitry/plugins/capabilities.py`](../src/circuitry/plugins/capabilities.py).

**Residual risk.** The tag table is current best judgement, not a formal
proof: a plugin not bundled with Circuitry carries no tag at all (needs
none, by the same rule untagged stdlib-only plugins do) and a user-authored
one should be read before it is trusted the way any new dependency would be.
Consent is about *capability class*, not about what a specific call does
with it — approving `network` for a document approves every networked tool
it uses, not just the one the user had in mind. Whether `embed` and `rerank` ask
for `python_eval` depends on whether the model's name is a folder where the run
starts. On Windows, cof asks about a path only where it ends outside the
library's folder. electricity asks there also where it goes through another
folder and comes back by `..`, but not where a link outside leads back. A tool
that logs in somewhere
does there what that login may: with `sql`, a database superuser's can read
files and run programs on the database's own machine, and `comfyui` runs the
document's own workflow with every node that server has. What a document asks the
user's own model is not gated: a prompt can hold anything the document has
been allowed to read, and goes to the provider the host configured. If that
model looks things up on the web by itself, a prompt can tell it where, and
where a provider runs models by anyone (Replicate, through litellm), the
document picks whose. With litellm, a model's name can also be an agent of the
user's own (`langgraph/...`, `bedrock/agent/...`), which is then given the prompt
and may act on it. `mcp`
reaches the servers the host configured, whatever those can do; leave it out
of `enabled_tools` where that is too much. Some tools tell of this machine
without needing consent (`system_info`, `process_list`), as their answers can
only go that same way. A document also sees its own path, those of the library
entries it uses (`meta.library_ref`), and the names of the adapter and the model
it runs with. An entry of a `folder` source is on the user's own disk
already, so it may read the prompt files of the project around it (§10) and
name its documents without asking. A file that a document only reaches as it
runs (a script its `shell` step starts, the prompt text a state path names, §10)
is data to it, and no part of what was approved. What a library document hands
back to one of the user's own is data there, too: one that needs nothing is
never asked about, so don't run its answer as a command or as steps unread.
`cof fetch` or `cof eject` writing a file to disk, then a
later `cof run ./that-file.yml`, is a run by path (§6) and is never gated
here, whatever the file's origin — read a fetched file before running it
that way, or run it through `cof run-library`. (`cof eject` puts a library's
entry in the current folder under the name it shows, never where the library
has it: `.github/workflows/`, say.)

**The remote-library-source gate now covers every surface (#334).** It was
wired only into `cof run`'s own resolution at first; the residual this
noted — the TUI Library view's "run this entry", the SDK, MCP, and REST
reaching a remote source's resolved path without going through it — is
closed: the TUI's Library view (and the Runs view's replay of a stashed
`cof run`) resolves a bare name the same way `cof run` does and carries
whether it came from a refreshable source through the hand-off;
`circuitry.api.run_orchestration`/`run_shared_orchestration` take an
`allow_capabilities=` parameter, since the embedding program is itself the
host deciding what runs; and the MCP server's `run_orchestration` tool
resolves a bare name against the same registry `cof run` builds and applies
the same gate. Neither MCP nor the REST trigger exposes any field a caller
can use to grant capabilities on their own behalf — only `cof trust`'s
store, consulted by content digest, can do that; a document whose digest
was never consented there simply refuses, naming `cof trust <document>` the
same way `cof run` does from a script or CI. The TUI refuses the same way
rather than opening a dialog — a deliberate choice, not a technical limit
(a modal could run on the UI thread before the worker starts): the same
refusal every scripted/CI surface gets keeps one message and one path to
approve a document (`cof trust <document>`) instead of a second,
TUI-only grant mechanism. REST's own
`orchestration_path` is always a file under the service's
`orchestration_root`, never a name resolved against a library source, so it
stays a run by path (§6) at the top level regardless of surface — a
`use: ref:` child reached from it is still independently gated, same as
every other surface.

**The cache-path hole (#337).** A refreshable (`github`-type) `library.sources`
entry is served from a SHA-pinned local cache directory
(`circuitry.cli.github_source.GitHubSource.cache_dir`); naming that cached
file by its raw, resolved (symlinks followed) path — instead of the library
name `cof run hub/entry` resolves — used to look exactly like a run by path
(§6): trusted, ungated, no consent asked. An MCP caller can name an absolute
path just as easily as a name, and is not the host. `circuitry.cli.
runtime_shim.run()` now classifies a resolved `orchestration_path` the same
way regardless of which string named it: a path inside any configured
refreshable source's cache directory
(`LibraryRegistry.is_cache_path`) gets the whole-document gate, on every
surface, since that check runs once centrally rather than per-surface. A
`use: path:` that the user's own document points into such a directory names a
library entry too: it is limited, and asked about by its own digest. A
`cof fetch -o file.yml` copy (a *different*, filesystem-backed "shared
library", see `circuitry.cli.shared_library`) stays an ordinary run by path
as documented above — its destination is the caller's own `-o` choice, not
a source's cache directory, unless deliberately pointed there. So is the text
of `cof run changed.yml --as issue.yml` (#1130), wherever `--as` points; a file
in a cache directory is refused as that text, or `--as` would be another way
around the gate. Replaying a
`cof run-library` run via `cof run --last` or the TUI Runs view's replay
now also carries that run's own `remote_library_source` classification
through the stash, closing a second hole (also #337) where a replay skipped
the gate the original run applied.

**The separate-read race (#405).** The digest for the whole-document
gate, the `document_hash` a run stamps at `runtime.last_run`, `cof
trust`'s own recorded digest, a `--resume` change check, and the
declared-prompt/template text compilation actually uses used to each read
the document and every referenced prompt file with their own, independent
call to the filesystem. A file edited in the window between one of those
reads and compilation's — fast, but not zero, especially for a
long-running document, a remote filesystem, or a `use: ref:` child whose
consent is checked well before it is ever dispatched — was compiled and
run with content nobody was asked to approve. Each of those surfaces now
owns a cache for its own one load/consent/compile cycle — never a cache
shared *across* cycles, which would just move the race rather than close
it (a `use` effect re-dispatched later, say, must still see whatever is
on disk *then*, not a stale read from the first time it ran): the digest
and the compiled tree use the same bytes in every cycle.
Implementation: [`src/circuitry/core/prompt_files.py`](../src/circuitry/core/prompt_files.py),
[`src/circuitry/core/prompt_compose.py`](../src/circuitry/core/prompt_compose.py),
[`src/circuitry/core/compiler.py`](../src/circuitry/core/compiler.py).

### 10. Prompt files (`{file: <path>}`)

A declared prompt, a `prompt`/`yield` effect's `template`, or a message's
`content` can name a file instead of carrying its text inline (#396). The
file is read when the document is loaded and compiled — before any effect
runs. Capability consent (§9) runs before that compile step and hashes every
referenced file, from the same one read per cycle that §9 gives both callers
(#405 above); no document is shown that hash. Without a boundary, a document
that can name an arbitrary path could read anything the host process can:
credentials, another project's source, `/etc/passwd`.

**Mitigation.** The path is a literal relative path (no `{{ }}` — a path
built at render time can never reach this; it is read at compile time, from
the document's own text) resolved against the directory of the document
that names it, then — after symlinks are resolved (`prompt_files.real_path`),
so a symlink inside the project pointing outside it is still caught, and one
that can't be followed is an error: it goes in a circle, or can't be read,
though macOS opens what is behind one like that — checked against *that document's project*: the directory of the nearest
`circuitry.config.json`/`config.json` at or above it, or its own directory
when there is none. A library document (`use: ref:`, `cof run-library`)
resolves the same way, against *its own* location rather than the parent
document's — with one exception: a document that was fetched is confined to
what was fetched instead, never anywhere else on disk — a `github` source to
the cached tree at the pinned commit, a `cof run-library` asset to its own
directory — since neither has a project config of its own to discover, and
one above the cache (in the home directory, say) would make a project of
everything below it. A file such a document names by `use: path:` stays
inside the same boundary. A folder/curation source already on disk (or a plain `path:`/`orchestration:`
field) gets the ordinary rule above, applied to the child's own directory —
not necessarily the whole source's tree: a source with no
`circuitry.config.json`/`config.json` anywhere above the specific document
confines to that document's own directory, the same as any other file
without one. An absolute path, or one that resolves outside the confinement
root, is a `cof check`/compile error naming the field, same as a missing,
unreadable, non-UTF-8, or over-1-MiB file. A document generated at run time
(a reflector/decompose plan, a `use: inline` child) cannot use `file:` at
all — it has no file of its own to resolve a relative path against, so this
is a compile error there too, not a narrower check. Implementation:
[`src/circuitry/core/prompt_files.py`](../src/circuitry/core/prompt_files.py).

**Residual risk.** Confinement is to a *project*, not to the one file a
`use: ref:`/`path:` child itself is — a prompt file anywhere else under the
same project (or, for a `github` source, the same cached commit) is
reachable, by design (so `../shared/voice.md` works across sibling
documents). A host that
trusts a document at all is already trusting everything under its project
by this same reasoning §1 and §6 already apply to `use: inline`/`path:`
children and project config discovery. Content a prompt file carries (and a
declared prompt's own text) is itself prompt text once rendered — it is
never treated as something else — and a `{{> name}}` splicing it in never
re-renders the result, so a file's own content cannot carry a template tag
that executes again (see [Mustache Template Interpolation](./orchestration-reference.md#mustache-template-interpolation)).
The one place resolved prompt text *does* become something else is a child
document's own source: `{{> gen}}` inside a `use: inline` string becomes
part of what gets parsed and compiled as that child's YAML, exactly as
`{{{prime.gen.value}}}` already does there — not new to this feature, and
gated the same way (`use: inline`'s own content is this document's own,
never independently trusted).

### 11. Generated documents

A document produced while a run executes — a reflector's plan, a `use`
whose `inline:` is rendered from state, or a decomposition plan — can carry
a tool effect that looks exactly like a document the author wrote by hand:
the same `params.allowed_commands` on a `shell` effect, the same
`provider:` tokens. Section 2's shell allowlist widens "only from a
literal, unrendered list" — but in a generated document, every list is
rendered content that merely *looks* literal once parsed. Tools that run
commands without going through the `shell` plugin's allowlist at all are
open to the same problem: `agent`, `service`, `python_eval`, `git`,
`docker`, `kubectl`, `gh`, `yt_dlp`, `ripgrep`, `pytest`, `awk`, `sed`,
`pandoc`, `mediainfo`, `imagemagick`, `exiftool`, `7z`, `ping`,
`traceroute`, `linter`, `ocr`, `gpg`, `diff_patch`, `pdf_render` and
`ffmpeg` each shell out to their own fixed binary with effect-supplied
arguments, with no allowlist of their own to widen or narrow.

**Telling a generated document from an author's own.** An author-written
`inline:` whose *structure* is literal — the same keys, the same number of
effects, the same list lengths as its own unrendered template — with only
scalar values templated in, counts as the author's own content and keeps
working exactly as before. The test: parse the `use` effect's own `inline:`
text *before* Mustache rendering as YAML; if that parse succeeds and its
shape (dict keys, list lengths, recursively) matches the rendered, parsed
document exactly, every difference is a templated *value*, not generated
structure — except at a security-sensitive key (`type`, `provider`,
`allow_tools`, `allowed_commands`, `shell`, `inline`, `path`, `ref`,
`orchestration`, and a condition's `mode` that renders to `decision`), where even a value that merely *renders to* what the
author could have written counts as generated: a Mustache tag that renders
to `shell` today can render to anything else tomorrow, a tag there that
waits for a step of the child counts too, and a nested
`inline:`/`path:`/`ref:`/`orchestration:` that renders to a different
document than the author wrote must never pass as the author's own just
because the surrounding structure still matches. A parse failure (the
common case — the whole `inline:` is one `{{{...}}}` tag) or a shape
mismatch anywhere means some or all of the document only exists because it
was rendered: generated. An unquoted tag where YAML expects a value
(`seconds: {{seconds}}` reads as a nested flow mapping) is such a parse
failure too. A reflector's plan has no author template of its
own to compare against at all — it is always generated. **Generated-ness
is inherited**: every effect textually inside an already-generated
document is itself generated too, whatever its own shape looks like — a
document the model wrote has no "author's own template" anywhere inside
it, including a nested `use: inline:` whose own unrendered text happens to
match its rendered shape by coincidence, and including a `use:
{path:}`/`ref:`/`orchestration:` child that loads from disk: it no longer
gets a fresh ceiling of its own just because it names a separate file,
once the document that carries it is itself generated. A `path:`/`ref:`
child of a document that is *not* itself generated is unaffected — it
stays its own, independently trusted document, exactly as before. Both
engines apply exactly this test, so a document that is generated on one is
generated on the other.

**Where the check runs.** A generated document's own text is checked
twice. First, statically, when the generated document is compiled, before
any of its effects run: a document whose own text already breaks a rule —
a literal `allowed_commands` entry outside the allowlist, a literal
`shell: true` on a `service` effect, a tool provider outside the ceiling —
is refused up front, under the generating `use`/`reflector` effect's own
`on_error`, naming the generated effect, the provider or command, and the
fix. That static check can only ever be as strict as the parsed document
lets it be: it cannot see what `params_json` will merge in once rendered,
and it cannot resolve a `{from: ...}` reference to the value it will
actually dispatch with. Second, and authoritatively, right before every
tool effect inside a generated document actually dispatches, on every
retry: the final provider name (normalized exactly as plugin lookup
normalizes it) and the final params, after Mustache rendering and the
`params_json` merge, are checked against the same rules. A violation only
this second check can see — a value `params_json` set, or a `{from: ...}`
reference that only resolved to an unauthorized value once rendered — is
refused at that point: the effect fails that one attempt and is never
retried, recorded on the effect the same way any other failure is, under
the generating effect's own `on_error`. The two checks call the same rule
functions against whatever each can see, so they can never disagree about
what a rule means — but the first can still be *stricter* than the second
on a value that hasn't rendered yet: a still-templated `shell:` counts as
true under the same boolean coercion the `service` plugin itself uses,
and a still-templated `command:` entry is never a bare name, so the first
check refuses either one up front even when it would end up rendering to
an allowed value. The second check, seeing the value actually rendered,
may allow what the first refused this way, and anything the first check
passes is still checked by the second.

**What is checked.** A generated document's `shell` effects may run only
what the host config and the document that generated it already allow: the
union of the default/host-pinned allowlist and every literal `shell`
effect's own `allowed_commands` anywhere in the enclosing, non-generated
document's own text. A generated effect's own `params.allowed_commands`
narrows that set further when it names fewer commands, but never widens
past it — entries outside it are refused by name, naming the fix (add the
command to a literal shell effect's `allowed_commands` in the document, or
to `runtime.plugins.shell.allowed_commands`). A generated `service`
effect's `params.shell` is decided the same way the `service` plugin
itself decides it (never a separate, narrower boolean test that could
disagree with what actually runs) and a true value is refused outright; a
`service` effect that starts a process without `shell: true` has its
executable (the first element of its argv list) checked the same way the
`shell` plugin checks its own `command`: a bare name, present in the same
allowlist a `shell` effect would be checked against — a path never counts
as a member of that allowlist, however it compares. That start's own `env`
may not set `PATH` or any `LD_*`/`DYLD_*` key, which would change how the
executable resolves or loads. The decomposition planner itself runs as its
own literal document, so decomposition still works inside a generated
document; the plan it produces runs with the limits. `params_json` can
never set `allowed_commands` or `shell`; the two checks above are what
decide a generated `service` effect's `shell`, never a value `params_json`
carried in. A generated document may use only the tool providers the
document that generated it uses itself, statically (every `type: tool`
effect anywhere in that document's own text, including inside a literal
`use: inline:` child, and `systemone` for a `mode: decision` condition, which
asks through that tool's plugin), plus whatever the generating `use`/`reflector`
effect's own literal `allow_tools:` field adds — never a rendered value,
`params_json`, or a state reference; `cof check` rejects any of those, and
validates each name against the known tool-plugin providers. Because
generated-ness is inherited, a nested `use`/`reflector` effect's own
`allow_tools:` is itself part of the enclosing generated document's text
whenever that document is itself generated, and can never grant anything
beyond what the enclosing document was itself allowed — naming something
beyond it is refused, not silently ignored. A provider that isn't a real
plugin at all is not refused here — it still fails the ordinary way (an
"Unknown plugin" error) once the generated document actually tries to
dispatch it, since adding an unknown name to `allow_tools` would itself be
a `cof check` error. The `kind` of a `sql` step counts as a part of the tool's
name: where the document uses `sql` with a SQLite file, a plan in it can use
SQLite, and neither the server whose address is in the environment nor DuckDB,
which reads and writes any file. Where the document leaves the kind to the run (a
template, a `{from: ...}`, `params_json`), and with a literal
`allow_tools: [sql]`, it is every kind. A kind that the plan itself leaves to
the run is looked at right before the step. `postgres` is the old name of `sql`
with `kind: postgres`, and counts as the same. What the plan does inside of a
kind isn't limited further: another SQLite file is the same kind. It can't name
another variable for a server's address (`url`).

**Decomposition plans.** A decomposition plan (`runtime.complexity.decomposition`)
is generated too and runs with limits of its own: when the context it runs
in already has limits (the plan is itself nested inside an already-generated
document), it inherits them unchanged; otherwise its limits are the
document it serves uses itself, statically, plus a fixed set of
side-effect-free data tools every plan is always allowed, since it has no
`use`/`reflector` effect of its own to carry an `allow_tools:` and its own
merge step commonly needs a tool to combine chunk results the document it
serves doesn't otherwise use: `json`, `regex`, `math`, `cel`, `clock`,
`base64`, `hex`, `uuid`, `validate_yaml`. `csv` and `hash` are deliberately
not in that set: both support reading an arbitrary local file by path
(`from_path`), which is not a side-effect-free data transform.

**Questions to a person.** What a person reads in an `ask` step is trusted more
than other text of a run, and what they answer can decide what is published or
deleted. So a generated document may ask only where the author wrote a literal
`allow_tools: [ask]`: that the author's document asks something itself isn't
enough, which is where `ask` differs from every other tool. The plan of a
decomposition never may, also inside a document that may. In a run that may
ask, no program that a step starts gets the stdin with the answers (for a
document that the run itself has written, see `docs/plugins/ask.md`). A text to
show loses its control characters and those that turn its direction
(`ask/form.py::one_line`, `several_lines`), so that it can't pass for something
else on a terminal. The answers are part of the saved state, and so is the file
of `--answers` as far as it was used: there is no kind of field for a password,
and a form that asks for one by its `type` or `format` is refused.

**Plainly: a tool provider that runs code by design passes that same power
to a generated plan, once the document uses it.** The ceiling above is a
tool-provider allowlist, not a sandbox — a document that itself uses a
shell interpreter the document allows (`node`, `python`, `env`, `find`,
`xargs`, and the like), an `awk` program, one of the `agent` CLIs, or a
`service` with a given executable already allowed, hands a generated plan
or a rendered `inline:` the same power to run arbitrary code through that
same provider, inside whatever that interpreter/program/CLI itself can do —
the tool-provider ceiling only ever decided *which* tool a generated
document can reach, never what that tool itself is capable of once
reached. If a generated plan must be held to less than the document's own
literal effects can already do, put the generated path in a separate
document with its own, narrower tool providers.

Implementation: [`src/circuitry/generated_doc.py`](../src/circuitry/generated_doc.py),
and the equivalent Rust module,
[`electricity/crates/electricity-vm/src/generated_doc.rs`](../electricity/crates/electricity-vm/src/generated_doc.rs).
See [the orchestration reference](./orchestration-reference.md) for the
author-facing `use`/`reflector`/`allow_tools:` fields.

**Residual risk.** The structural test is deliberately coarse (whole-document
shape, not per-field): an author-written `inline:` that happens to add or
drop a key between its unrendered template and the rendered result — a
`{{#if}}`-style block helper producing a different-length list, say —
counts as generated even though a human wrote every line of it, and then
needs `allow_tools:` for anything beyond what the document already uses.
That is the conservative direction to err in.

### 12. Secrets (`runtime.secrets` and `{secret: ...}`)

A host or a trusted document defines named secrets under `runtime.secrets`
(the macOS Keychain, a command's stdout, or an environment variable — see
[Secrets](./orchestration-reference.md#secrets-in-http-headers-and-a-subprocess-tools-env)
for the full shape); an `http` effect's `params.headers` or a subprocess
tool's host `env` names one with `{secret: <name>}` to use it without the
value ever reaching the document's own data flow.

**Mitigation.** `core/tool.py::ToolRuntime.execute` creates one
`secrets.py::SecretValues` instance before its retry loop and resolves
every `{secret: ...}` reference through it (`resolve_secret`); a name
resolves once per effect dispatch, retries included, never earlier and
never cached across effects. The value
never reaches `params`, `meta.params_rendered`, `meta.raw`, an error, the
events stream or a log; anywhere it would otherwise be echoed (a response
body, a response header, a process's output or error text), it is replaced
with `[secret:<name>]`. Only a `{secret: ...}` literal the document writes
in `params.headers` or a subprocess tool's `env` is resolved — one that
arrives through `params_json` or a `{from: ...}` reference fails the effect
rather than resolving, and one anywhere else in `params` is a `cof check`
error, so a secret can't be smuggled into a field this mechanism doesn't
cover. Only a trusted document (run by path) may name a secret at all; a
limited one that does is refused before anything runs.

**Residual risk.** A definition holds no secret, only where to read one —
so a document that can set `runtime.secrets` (a trusted one) could point a
name at a command or Keychain item the host did not intend, if the host
also lets that document choose which `{secret: ...}` names are used. As
with host settings generally (see [Section 6](#6-host-settings-versus-orchestration-documents)),
the boundary is "trusted or not", not "what the secret is called".

### 13. Saving a response body to a file (`http`'s `save_to`)

`http`'s `save_to` writes a 2xx response body to a file as raw bytes,
never decoded and never kept in state — the exception to `http` otherwise
holding its response in `value`.

**Mitigation.** `http.py::_save_target`/`_save_body`/`_move_into_place`
resolve the target against `within` (or the run's working directory) with
symlinks resolved first, so a `..` segment or a symlinked directory leading
outside that base is refused before any request is sent; a target that is
itself a symlink or a directory is refused even with `overwrite: true`.
The body is written to a temporary file next to the target and moved into
place only once it is complete and under `max_bytes`: `_move_into_place`
replaces the target atomically (`os.replace`) under `overwrite: true`, or
claims the name exclusively otherwise, so a failure midway never leaves a
partial file at the target and, under `overwrite: true`, never removes an
existing one it did not fully replace. Only a document run by path may name `save_to` or
`within` at all — `http.py::reject_limited_save_to` refuses a limited
document's attempt (in `params`, through `{from: ...}`, or through
`params_json`) at `cof check` time or, when it only appears once rendered,
at that effect's own dispatch.

**Residual risk.** `save_to` needs no capability of its own beyond `http`'s
own `network` tag, so a document that capability consent already asked
about for `http` can write a file on disk without a further prompt. A
limited document (fetched, a library entry, or one a tool/reflector chose)
can never name `save_to` at all — unless the host sets
`trust_orchestration_runtime`: `cli/runtime_shim.py::run` passes
`trusted=document_trust_document or cfg.trust_orchestration_runtime` into
`core/compiler.py::compile_orchestration`, so that setting makes every
document's `_current_document_trusted()` true and `limited` false there,
not only one run by path. With it set, any document can use `save_to`
with only `http`'s own `network` consent. `within` bounds *where* a file lands, not
how large the run's disk footprint grows across many effects; `max_bytes`
bounds one response, not a document that calls `http` with `save_to`
repeatedly.

### 14. The `service` tool

`service` starts, queries and stops a long-running background process by
name — one of several tool plugins that run an operator- or
document-supplied command outside the `shell` allowlist (see
[Section 16](#16-tool-plugins-that-run-a-command-outside-the-shell-allowlist)),
and the only one that leaves something running after the effect returns.

**Mitigation.** `ServicePlugin._start` records ownership (`check_ownership`,
the process group id, its start time, the machine's boot time) before
signalling anything, so `stop` and a later run's `start` can prove a given
process group is still the one this plugin started rather than a reused
pid; a stale record is dropped, never acted on. A port already held by
another process is reported, by pid/command/working directory when `lsof`
is available, but never signalled. `service` needs the `shell` and
`network` capabilities, so a fetched or referenced document asks for
consent before using it, the same as `shell`. A host may additionally pin
`runtime.plugins.service.allowed_commands` — its own ceiling, matched the
same way as `shell`'s (#381): a bare `command[0]` (never a path) must be
in the pin, and `shell: true` is refused unless the pin names `sh` (which
then admits any string — the pin is all or nothing in shell mode). The
check runs before anything else `start` does: no state directory, no port
claim, no process. This pin is a ceiling even for a trusted document, the
same as `shell`'s own (`cli/effective_settings.py::_CEILING_LIST_KEYS`).

**What it does not guard.** Without a host pin, `service` runs any
command it is given, as an argv list or (with `shell: true`) a `/bin/sh
-c` string — `runtime.plugins.shell.allowed_commands`, the `shell`
plugin's own pin, never applied to `service` and still does not.
`service`'s own pin bounds *which* program it may run, never what that
program's own arguments can do once started (the same residual risk
Section 16 describes for every tool plugin with a fixed or pinned
binary). A host that enables `service` without setting
`runtime.plugins.service.allowed_commands` still lets a document run any
command through it — being in `enabled_tools` without a pin of its own
widens what a document can run, not just what it can leave running.

### 15. `systemone`'s `api_key_env`

`systemone` sends a bearer token read from an environment variable named
by `runtime.plugins.systemone.api_key_env` — a host setting, never an
effect param.

**Mitigation.** `SystemOnePlugin._api_key` requires `api_key_env` to match
an identifier pattern (`_ENV_NAME`, letters/digits/underscore, not
starting with a digit) rather than take any string, and rejects a
resolved value containing characters that can't be sent in a header.
That pattern only rejects a value shaped unlike a name at all; a pasted
key that happens to be identifier-shaped (`sk_abc123`) still passes it as
a "name". `SystemOnePlugin._server` refuses a `base_url` carrying its own
`user:pass@` userinfo, and — unless `allow_remote` is set — refuses any
host that is not loopback (`localhost`, `127.0.0.0/8`, `[::1]`), by
literal host check rather than a DNS lookup that could resolve
differently at request time. An effect param named `base_url`,
`api_key_env` or `allow_remote` is a `cof check` error and a dispatch-time
refusal, the same as any other `runtime.plugins.<name>` host setting a
document's own params may not set.

**Residual risk.** Unlike an adapter's `api_key_env`, which
`cli/effective_settings.py::_strip_document_api_key_env` strips from a
document's `runtime.adapters.<name>` block unconditionally, nothing strips
`runtime.plugins.systemone.api_key_env` from a trusted document's own
`runtime.plugins` block. A trusted document can therefore choose which
environment variable `systemone` sends as a bearer token, not only config
— and, with `base_url` on a loopback host it also controls (or, with
`allow_remote: true`, any host), send that variable's value there. With
`allow_remote: true` and `base_url` on `http://`, the value also crosses
the network unencrypted; `systemone` does not enforce `https://` for a
remote server, only loopback-by-default.

### 16. Tool plugins that run a command outside the shell allowlist

`runtime.plugins.shell.allowed_commands` governs only the dedicated `shell`
plugin. Every other plugin tagged with the `shell` capability in
[`plugins/capabilities.py`](../src/circuitry/plugins/capabilities.py) also
runs an external binary, and that pin does not reach any of them:

- **One fixed binary, document-supplied arguments.** `docker`, `kubectl`,
  `gh`, `git`, `yt_dlp`, `ripgrep`, `pytest`, `awk`, `sed`, `pandoc`,
  `mediainfo`, `imagemagick`, `exiftool`, `7z`, `ping`, `traceroute`,
  `linter`, `ocr`, `gpg`, `diff_patch`, `pdf_render` and `ffmpeg` each
  normally run one binary their name (or docstring) says, picked by
  `shutil.which` over a fixed candidate list (`linter` tries `ruff` then
  `eslint`) — a document's `params` only choose that binary's own
  arguments, through `_subprocess.py::GenericSubprocessTool` or a plugin's
  own command builder (`ffmpeg.py::FfmpegPlugin.execute`, `gpg.py`'s
  multi-mode builder, ...). But a host setting,
  `runtime.plugins.<name>.binary` (`_subprocess.py::plugin_binary_override`),
  overrides which binary that is for any of them, to any path — flagged by
  `cli/config_trust.py::host_sensitive_reason` as "tool binary or
  environment: what Circuitry executes" — and a trusted document can set
  it too, the same as any other `runtime.plugins.<name>` host setting (see
  [Section 6](#6-host-settings-versus-orchestration-documents)). The
  allowlist's whole purpose — deciding *which* program may run — doesn't
  apply to a tool whose binary is fixed by the host or a trusted document,
  not chosen per effect; the risk it doesn't cover is what that program's
  own arguments can do (an `imagemagick`/`ffmpeg` filter graph, a
  `git`/`gh` subcommand that writes or pushes, a `kubectl`/`docker`
  command against a live cluster or daemon), which is each plugin's own
  concern, not the allowlist's.
- **An arbitrary command, chosen per effect or in config, bounded only by
  its own optional pin.** `service` (see
  [Section 14](#14-the-service-tool)) runs whatever command its own
  `params.command`/`params.shell` names, governed by its own
  `runtime.plugins.service.allowed_commands` pin — never `shell`'s — which
  is optional and, unset, bounds nothing. `mcp`
  (`plugins/mcp_client.py::McpPlugin`) starts the stdio command configured
  per server under `runtime.plugins.mcp.servers`; it is tagged only
  `network` in `plugins/capabilities.py`, not `shell`.
  `runtime.secrets.<name>.command` (`secrets.py::_command_output`) runs an
  arbitrary argv the same way, defined under `runtime.secrets` by the
  host or a trusted document (see [Section 12](#12-secrets-runtimesecrets-and-secret-)).
- **Not a single command at all.** `agent` (see
  [Section 2](#2-tool-plugin-shell-out)) runs a whole delegated coding-agent
  session with the user's own permissions — not sandboxed by this or any
  other allowlist.

`service` is the only plugin in this section with an `allowed_commands`-
style pin of its own (#381); none of the others has one — a host that
relies on `shell.allowed_commands` to bound what a document can execute
still needs to leave every other name above out of `enabled_tools`, or set
`service`'s own pin, since neither allowlist bounds a plugin it does not
itself govern. A trusted
document can also set `runtime.plugins.<name>.binary`,
`runtime.plugins.mcp.servers` or `runtime.secrets.<name>.command` itself
(the same trust rule as any other `runtime.plugins`/`runtime.secrets` host
setting, see [Section 6](#6-host-settings-versus-orchestration-documents)),
so that bound also depends on which documents the host trusts, not only on
`enabled_tools`.

---

### 17. What a run shows on the terminal

A `report`, an error, a name or a library entry's description is text that a
document, a model or a web page wrote. A terminal acts on control sequences in
the text it is given: they can hide a line, move the cursor or, in some
terminals, fill the clipboard.

**Mitigation.** cof, its TUI, electricity and osi leave control characters out of
what they show, but for a line break and a tab
(`circuitry.output.without_controls`), and the characters that have the text
after them written the other way round. That goes for the result that a run ends
with and the value that `--tail` prints on a terminal, too. Brackets in such a
text are only that: they don't start a colour, a link or something to click on.
JSON, files and what `--tail` gives another program keep the text as it is.

### 18. Questions that wait for a person

An `ask` step waits for an answer that decides how the run goes on: what is
published, sent or deleted. Any terminal of the same user can give it with
`cof answer`, so the question and the answer are files.

**Mitigation.** They are in `~/.local/state/circuitry/questions` (or where
`CIRCUITRY_QUESTIONS_DIR` or `XDG_STATE_HOME` says), a folder with mode 0700 whose
files have 0600. If it belongs to somebody else or is open to others, the step
fails and says which `chmod` helps, instead of asking there. Files are opened
without following links, and what isn't a plain file, is larger than 64 MiB or
isn't a whole answer is refused with a reason (`ask/folder.py`,
`electricity-ask/src/folder.rs`). Exactly one answer counts, also if two come in
the same moment, and `meta.question.from` in the state says where it came from.
The run checks it against the form with the same code as every other answer. Nothing
goes over a network. The folder of a run goes with the run. Every program that a
step starts has `CIRCUITRY_RUN_ID` in its environment, and `cof answer` refuses to
work there. A question that a model wrote says so.

**What it does not guard.** Other users can neither read nor answer a question. A
program that runs as the same user can: it can write the file itself, or take
`CIRCUITRY_RUN_ID` out of its environment, just as it could type into the terminal.
That goes for the programs of the run as well, a coding agent among them. `from` is
what the sender says of itself. So a question protects against a mistake, and against
a model that goes ahead too soon. It isn't a lock against a program that means harm
and runs with the user's own rights; for that, run the program in a container
or as another user.

## What Circuitry does NOT defend against

These are deliberate non-goals. Reports about them will be acknowledged but
treated as expected behavior, not vulnerabilities.

- **Malicious user-authored orchestrations.** A user with the ability to
  write a `.yml` file in the project directory can do anything the host's
  config lets Circuitry do — invoke the configured models, shell out via
  enabled tool plugins, download from the shared library, etc. Circuitry runs
  YAML it is told to run; what a document cannot do is change the host's
  config (see 6 above).
- **Models that exfiltrate data via tool calls.** A model can choose to
  emit any arbitrary string for any tool argument. If the orchestration
  trusts model output enough to feed it into a tool call, Circuitry will
  carry out that call.
- **Prompt injection.** If untrusted text reaches a prompt template,
  the model may follow injected instructions. The framework provides no
  prompt-injection mitigation; that responsibility belongs to the
  orchestration author (input sanitization, output schema enforcement,
  defensive system prompts).
- **Resource exhaustion from runaway loops.** `max_iterations` is a cap the
  orchestration author sets, not a built-in floor — a loop with no cap runs
  until its collection or condition ends it. An `each` loop walks a
  collection resolved before its first pass, so a large one can run long
  but not forever; a `while` loop whose condition never goes false runs
  indefinitely.
- **Network-level attacks on adapter endpoints.** TLS validation is
  delegated to the underlying transport (`urllib`, `httpx`, or the vendor
  SDK). Misconfigured TLS in the user's environment is the user's problem.
- **Side-channel attacks against models.** Timing, token-count, or
  cache-state leaks from third-party model providers are out of scope.

---

## Known limitations of the redaction helper

The deny-list is intentionally conservative; it favors false negatives over
false positives so that benign config doesn't get garbled. Specifically:

- It does not detect arbitrary high-entropy strings.
- It does not cover every vendor-specific API-key format — common ones are
  hardcoded; rarer ones may pass through.
- It does not strip secrets that appear inside *non-string* values (the
  helper walks dicts/lists/strings only).
- It does not cover secrets that arrive as part of a model response and
  end up persisted in `prime.<effect>.value`.

If you need stronger guarantees, use a real secret-scanner (e.g. `gitleaks`)
on artifacts before publishing them.
