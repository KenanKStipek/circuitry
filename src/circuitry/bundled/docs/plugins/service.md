# `service` tool plugin: start, own and stop background processes

Tool effects are synchronous calls. `service` is the one that leaves
something running: it starts a long-running process (a dev server for
browser tests or screenshots, a local API for an integration check) in the
background, waits until it is ready, and later stops exactly what it
started — never anything else on the machine.

One provider, three actions: `params.action` is `start`, `stop` or
`status`, and `params.name` names the service (letters, digits, `_`, `.`
and `-`). A name is unique per namespace within a state directory (bare
`name` counting as one namespace among the rest), so a later `stop` or
`status` — in the same run or a later one — finds it by name.

An optional `params.namespace` (same character rule as `name`) keys the
record by `<namespace>@<name>` instead of bare `name`: two orchestrations
using the same service name but different namespaces keep separate
records and processes — one's `stop` never reaches the other's, and
`status` in one namespace never reports the other's record. Ports stay a
machine-wide resource regardless: a port held by a service in another
namespace is still refused at `start`, naming that namespace and name.
Without `namespace`, behaviour — including the record's filename — is
exactly what it is without this field at all.

```yaml
- type: tool
  name: start_web
  provider: service
  params:
    action: start
    name: web
    command: [npm, run, dev, --, --port, "5173"]
    cwd: ./site
    env: {BROWSER: none}
    ports: [5173]
    ready: "http://127.0.0.1:5173/"
    ready_timeout_ms: 60000
    log: ./logs/web.log
```

## `start`

<!-- params: service start -->

| Parameter | Value | Without it | What it does |
| --- | --- | --- | --- |
| `name` | text | **an error** | What to call the service. `stop` and `status` find it by this name. Letters, digits, `_`, `.` and `-`. |
| `namespace` | text | none | Keeps two services with the same `name` apart, for instance one for each project. |
| `command` | list of texts or text | **an error** | The program and what comes after it, one text for each word. With `shell: true`, one text. A plan that a model makes during a run can only start programs that your config or a `shell` step of your own document allows. |
| `shell` | true or false | `false` | Has `/bin/sh` run the `command`, so that it can have pipes and the like. `params_json` can't set it. A plan that a model makes during a run can't use it. |
| `cwd` | text | the working folder | The folder to run it in. |
| `env` | mapping | none | Environment variables to set for it. A plan that a model makes during a run can't set `PATH`, or one that starts with `LD_` or `DYLD_`. |
| `ports` | list of whole numbers | none | The ports it will listen on. The step fails when one is taken. |
| `ready` | text or whole number | ready as soon as it has started | How to tell that it is ready: an address that answers, or a port on this computer that is open. |
| `ready_timeout_ms` | milliseconds | `60000` | How long to wait for `ready`. |
| `log` | text | a file in the tool's own folder | The file for what it prints. |
| `grace_ms` | milliseconds | `5000` | How long it has to end by itself before it is made to. With `start`, this is for a service that didn't get ready. |

<!-- /params -->

- `namespace` keys the record by `<namespace>@<name>`; see above. `stop` and
  `status` take it too.
- `ports` are checked before the service starts, recorded, and waited on by `stop`.
- `ready` counts any response below 500 from an `http(s)://` address, or a
  connection that a port on localhost accepts. The wait for it is never longer
  than the effect's own timeout (`timeout_ms`).
- `log` is `<state_dir>/<key>.log` when it isn't set (`<key>` is `name`, or
  `<namespace>@<name>`). stdout and stderr are appended to it.
- `grace_ms` is the time between SIGTERM and SIGKILL when a failed or cancelled
  start stops the process again.

**Certificate checks are off for an `https://` readiness URL.** A local dev
server usually has a self-signed or locally generated certificate, so the
readiness check does not verify it — use `ready` to learn "the server
answers", not to trust a remote host. The check also ignores any
`HTTP(S)_PROXY` in the environment.

What `start` does, in order:

1. **Already running?** If a service with this `name` is running and still
   provably ours (see [Ownership](#ownership)), it is left as it is —
   `start` is idempotent per name — and `value.already_running` is `true`.
2. **Ports.** Every port in `ports`, plus the `ready` port (or the port of
   a `ready` URL on `localhost`/`127.0.0.1`/`::1`), must be free: not
   claimed by another service this plugin is running, and not held by any
   other process. Otherwise `start` fails without starting anything and
   reports each holder's pid, command and working directory (via `lsof`
   when it is installed; without `lsof`, a connect check still detects the
   port as taken, without those details). **A holder is never signalled.**
3. **Start.** The process runs in a new session and process group, with
   stdin from `/dev/null` and its output appended to `log`. It is not part
   of the run's own process group, so a Ctrl-C in the terminal does not
   reach it. A signal that lands as this process is being started, or
   after it and before its record is written, still ends it: no process
   and no record are left behind.
4. **Record.** The ownership record is written before the readiness wait.
5. **Ready.** It waits for `ready`. If the process exits first, `start`
   fails with its exit code and the tail of its log; if it is not ready
   within `ready_timeout_ms`, `start` fails too. Either way the process
   group it started is stopped again and the record removed. If the run is
   cancelled (Ctrl-C, SIGTERM) during the wait, the group is stopped before
   the cancellation goes on. This cleanup only stops the group this `start`
   started: if another run stopped and restarted the service meanwhile, the
   new one is left alone.

`value`: `{name, running, ready, already_running, pgid, ports, log,
started_at}`, plus `namespace` when one was given. A failed start returns
`ok: false` (so `on_error` applies) with `meta.raw.port_holders` or
`meta.raw.log_tail`.

## `stop`

Stops the named service only if its record still proves it is ours:
SIGTERM to the whole process group, up to `grace_ms` (default `5000`) for
it to exit, then SIGKILL to whatever is left of the group — a child that
ignores SIGTERM does not survive. It then waits (up to a few seconds) for
the recorded ports to be free.

`stop` is idempotent: no record, or a stale one, is `ok` with
`value.stopped: false`. `value`: `{name, stopped, running, pgid, signal,
ports_free, port_holders, stale_record}`, plus `namespace` when one was
given — `signal` is the last one sent
(`SIGTERM`, or `SIGKILL` when the grace period ran out); `ports_free` is
`false`, with `port_holders`, if something else took a port over once the
group was gone. Only a group that survives SIGKILL fails `stop`.

## `status`

`value`: `{name, running, ready, pgid, ports, log, started_at,
port_holders, stale_record}`, plus `namespace` when one was given.
`ready` re-runs the start's own readiness check (`null` when it had
none); each entry of `port_holders` carries `ours: true` when it belongs
to this service's process group. A stale record is dropped and reported
in `stale_record`, never an error.

## Ownership

Every running service has a record, `<state_dir>/<key>.json` (`<key>` is
`name`, or `<namespace>@<name>`), holding its process group id, the group
leader's start time, the machine's boot time, its ports, its log path
and its command — plus `namespace`, when one was given; a record without
a namespace is byte for byte what it was before this field existed.
Records are claimed and written under an exclusive lock (`flock` on
`<state_dir>/.lock`), so two runs can neither both start the same service
nor take over each other's. `@` can't occur in `name` or `namespace`
(the same character rule as both), so the key is unambiguous.

Before any signal, the record must prove the group is still the one this
plugin started:

- **Boot time differs** — the machine has rebooted: the record is stale.
- **The leader is alive with the recorded start time** — ours.
- **The leader is alive with a different start time** — its pid now
  belongs to an unrelated process. Not ours: never signalled, the record
  is dropped.
- **The leader is gone but its process group still has members** — still
  ours: a pid cannot be reused while a process group with that id exists.
- **The group is gone** — the record is stale and dropped. A group whose
  only members are zombies (exited, but not yet reaped by the run that
  started them, which may still be running) counts as gone.

A stale record is dropped silently by `start`, `stop` and `status` alike.

The state directory is `runtime.plugins.service.state_dir` in config,
default `~/.config/circuitry/services` (beside the global config):

```json
{"runtime": {"plugins": {"service": {"state_dir": "~/.local/state/circuitry/services"}}}}
```

Give it a folder of its own. In any other one, a `.json` file that isn't the record of a
service stays as it is, and a service that has the name of such a file can't be started.

## Stopping it when the run ends

A service outlives the run on purpose — a later run can use it, or stop it.
To stop it when the run ends, win or lose, put the `stop` in a
[`finally:`](../guidebook/06-errors.md#cleaning-up)
block. `finally:` runs on success, on failure and on Ctrl-C/SIGTERM. A
second Ctrl-C while `finally:` runs exits at once: the service then keeps
running with its record, and a later `stop` still finds it.

```yaml
- type: dynamic
  name: with_web
  effects:
    - type: tool
      name: start_web
      provider: service
      params:
        action: start
        name: web
        command: [python3, -m, http.server, "8000", --bind, 127.0.0.1]
        ports: [8000]
        ready: "http://127.0.0.1:8000/"
    - type: tool
      name: page
      provider: http
      params: {url: "http://127.0.0.1:8000/"}
  finally:
    - type: tool
      name: stop_web
      provider: service
      params: {action: stop, name: web}
```

## Capabilities and platforms

`service` needs the `shell` and `network` capabilities (it runs a command,
and an `http(s)` readiness check reaches a URL): a fetched or referenced
document asks before using it (see the capability-consent table in the
[orchestration reference](../orchestration-reference.md#tool)).

`service` runs any command it is given — an argv list, or a `/bin/sh -c`
string with `shell: true`. `runtime.plugins.shell.allowed_commands` (the
`shell` plugin's own pin) does not apply to `service`; a host that wants
to bound what `service` can run instead pins
`runtime.plugins.service.allowed_commands` in config, a list of bare
command names (letters, digits, `-`, `_` — no paths):

```json
{"runtime": {"plugins": {"service": {"allowed_commands": ["node", "npm"]}}}}
```

With this pin set, `start` of an argv command refuses before anything
happens (no state directory, no port claim, no process) unless
`command[0]` is a bare name in the pin — a path (`./bin/x`,
`/usr/bin/python3`) is never a bare name, so it is always refused.
`shell: true` is refused unless the pin names `sh`; a pinned `sh` then
admits any string, so in shell mode the pin is all or nothing. The pin
follows the same host-ceiling rule as the shell pin (see
[Host settings versus orchestration documents](../threat-model.md#6-host-settings-versus-orchestration-documents)):
a limited document's `runtime:` block cannot set it, and a trusted
document's own `runtime.plugins.service.allowed_commands` intersects with
it rather than replacing it. Without a pin, `service` runs any command,
as before — a host that wants to rely on the shell pin alone still needs
to leave `service` out of the `enabled_tools` allowlist.

With `cof`, POSIX only (macOS, Linux). electricity has `service` on Windows
too, where a service ends with the run that started it, `shell: true` means
`cmd.exe /d /s /c`, and `stop` ends it at once (see
[On Windows](https://github.com/KenanKStipek/circuitry/blob/main/electricity/README.md#on-windows)).

The leader's start time comes from
`/proc/<pid>/stat` on Linux and `ps -o lstart=` elsewhere; the boot time
from `/proc/stat` or `sysctl -n kern.boottime`. `lsof` is optional.

## electricity

`electricity` runs `service` too, over the same record format (including
`namespace` and the `<key>.json`/`<key>.log` naming) and the same `flock`
on `<state_dir>/.lock`: a service `cof run` starts, `electricity run`
can stop or query, and the other way round, namespace included. The
host pin `runtime.plugins.service.allowed_commands` is enforced the same
way, with the same denial text, on both engines. Ownership (the process
group id, the leader's start time, the boot time) is checked the same way
on both engines before any signal, and a port held by a process the tool
didn't start is reported, never signalled, on both. The readiness probe follows
redirects the same way `cof run`'s own `urllib` opener does, and a `start`
cancelled (Ctrl-C, SIGTERM) while waiting for `ready` tears the group down
with the same graceful `SIGTERM`-then-`grace_ms`-then-`SIGKILL` an ordinary
`stop` uses.
