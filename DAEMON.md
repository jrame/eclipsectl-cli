# eclipsectl daemon

A normal command starts the same executable as `eclipsectl daemon serve` if needed. No separate daemon executable, Windows service or login hook is installed.

```sh
eclipsectl daemon status
eclipsectl daemon sessions
eclipsectl daemon stop
eclipsectl daemon restart
eclipsectl daemon serve --verbose
```

`status` and `stop` return exit code 0 with `running: false` when the endpoint is absent, including a stale Unix socket without a listener. Neither command starts a daemon. The daemon acknowledges `stop` before draining active calls. `restart` waits up to 15 seconds for the daemon to release its lifetime lock, then starts a replacement if needed. A rejected or failed shutdown ends the restart. After a CLI upgrade, `stop` and `restart` still use the version 1 shutdown request, including for daemons that predate contract fingerprints.

## Rebuilding a Windows development binary

A running Windows daemon holds its own executable open. If
`cargo build --locked` fails with access denied on `target\debug\eclipsectl.exe`,
compile in another directory and use that output with its own runtime:

```powershell
cargo build --locked --target-dir target\dev-next
$env:ECLIPSECTL_RUNTIME_DIR = Join-Path (Get-Location) 'target\dev-next\runtime'
.\target\dev-next\debug\eclipsectl.exe --help
```

To rebuild in the original directory, first use the original executable and
its runtime for `daemon status --json`. Compare the reported PID's path from
`Get-Process -Id <pid>` with the full path of the original executable. When
they match, ask that daemon to drain with `daemon stop`, then wait for the
verified process to exit before recompiling. A stop acknowledgement can arrive
while an operation is finishing.

The Windows installer uses a separate Cargo target directory for source
builds. During an upgrade it verifies the installation path and the PID on
the connected named pipe before sending a shutdown request. If the selected
runtime belongs to another installation, select the correct runtime and retry.
Use the same runtime settings as the installed daemon.

## Lifecycle and isolation

- WSL: Unix socket under `$XDG_RUNTIME_DIR/eclipsectl-cli`, falling back to the user's cache directory; directory mode 0700, socket mode 0600.
- Windows: local named pipe with a current-user SID ACL; remote clients rejected. Identity includes the runtime directory for isolated instances.
- Cache fallback: native cache directory plus `eclipsectl-cli/run`.
- `ECLIPSECTL_RUNTIME_DIR` overrides runtime storage for tests or isolated instances.
- Startup and lifetime file locks prevent competing launches and protect stale-socket cleanup.
- Shutdown after 300 seconds idle by default, never during an operation. `ECLIPSECTL_DAEMON_IDLE_TIMEOUT` (seconds, 1 to 86400) overrides it; it is read by the `daemon serve` process at startup, so restart the daemon to apply a change. An invalid value makes `daemon serve` fail with an explicit error. Unix SIGINT/SIGTERM and foreground Windows Ctrl+C request graceful shutdown.

Each request carries its effective connection configuration. Sessions are keyed by endpoint, authentication identity, MCP server and connection timeout; operation timeout applies per request. Changing projects or credentials never silently retains the first caller's configuration.

Calls sharing a session are serialized to preserve read gates and debug context. Different sessions can progress concurrently. Credentials stay in memory and private IPC; they are not written into metadata or process arguments.

The pool holds up to 64 session slots. Slots with queued or active work stay
reserved, including during polling. An idle session expires after 120 seconds
unused. The daemon checks this on new reservations and every 15 seconds. At
capacity it can evict the least recently used idle session immediately. If all
slots are reserved, a request for a new session returns `session_pool_full`.
Failed connections leave no empty slot once their callers finish. Transport
closure is bounded to two seconds per session and completed outside the pool
lock.

`daemon sessions` takes a snapshot without starting an absent daemon or
refreshing any MCP session. The text and JSON reports show only the server,
slot state, seconds since creation or the last completed reservation, queued
requests, request counts and pool counters. An active slot owns the session
lock, including during setup and polling. A reserved slot has callers waiting
to take it. The daemon may report an idle slot until its next expiration sweep.

After expiration or capacity eviction, the next request opens a new connection.
Re-establish the selected debug thread and frame as needed. Run `java read`
again before continuing an edit that depends on the session's read gate.

## Protocol and failures

IPC frames use a four-byte big-endian length followed by UTF-8 JSON, limited to 64 MiB per frame. Requests include a version and an action (`status`, `shutdown`, `sessions`, `doctor`, `doctor_compatibility`, `call`). Responses share the CLI's `ok/result/error` envelope. Partial reads and payloads above 100 KiB are supported.

The version 1 `status` response reports the daemon release version, its operation protocol version (currently 4) and `contract_fingerprint`. This fingerprint is the SHA-256 digest of the compiled JSON registry with object keys and operation entries sorted. JSON formatting, line endings and the order of operation entries do not affect it. Argument array order is preserved. Incompatible operation semantics outside the registry require a protocol version change.

The CLI checks all three fields on the same connection before sending a `sessions`, `doctor`, `doctor_compatibility` or `call` frame. Run `eclipsectl daemon restart` if the version, protocol or fingerprint is incompatible.

The compatibility action opens separate read-only catalog sessions in parallel.
It caps initialization at 5 seconds and catalog listing at 10 seconds or 64 pages per
endpoint. Configured timeouts apply when smaller. Its IPC timeout allows for bounded
session cancellation and response handling.

Daemon errors exit with code 1. The error code appears in `error.code` with `--json` and on stderr in text mode.

| Code | Meaning |
|---|---|
| `daemon_permission_denied` | The operating system denied access to the IPC endpoint. |
| `daemon_busy` | The IPC endpoint is busy. |
| `daemon_connection_failed` | The IPC connection failed for another reason. |
| `daemon_timeout` | The IPC exchange exceeded its deadline. Work may still be running. |
| `daemon_communication_failed` | Sending the request or reading the reply failed after connecting. |
| `daemon_invalid_response` | The reply was incomplete, malformed or missing required control fields. |
| `protocol_mismatch` | The daemon reported an incompatible IPC protocol, or its status identified a different protocol or CLI version. |
| `daemon_contract_mismatch` | The daemon status lacks a contract fingerprint or reports a different compiled registry. |
| `daemon_status_rejected` | The daemon refused the status request. |
| `daemon_stop_rejected` | The daemon refused the shutdown request. |
| `daemon_drain_timeout` | The daemon still held its lifetime lock after the restart wait. |
| `daemon_absent` | The daemon endpoint disappeared during an exchange that required it to be present. |

Startup does not contact Eclipse; sessions open lazily. Initialization defaults to 30 seconds, operations to 300 seconds. Queueing has a separate operation budget. The client allows queueing, initialization and execution rather than the old five-second IPC limit.

Transport errors and operation timeouts invalidate the session. The next call reconnects. Failed calls are **never replayed**, including after session-expiration HTTP 404 responses: Eclipse might already have executed an edit, build or launch. Re-read before retrying a Java edit after reconnecting.

No persistent credential-bearing logs are written. For diagnostics, stop the daemon and run `eclipsectl daemon serve --verbose`. Application logs use stderr; dependency trace logs are disabled.
