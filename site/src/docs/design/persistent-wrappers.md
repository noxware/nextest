# Persistent run wrappers

This prototype adds `persistent = true` to `[scripts.wrapper.<name>]`. Nextest
starts that command once per run, on the first selected test that uses it. Tests
sharing the wrapper share the process, including across stress iterations.
Existing per-test wrappers are unchanged.

```toml
experimental = ["wrapper-scripts"]

[scripts.wrapper.cache]
command = ["prevtest-server"]
persistent = true

[[profile.default.scripts]]
filter = "all()"
run-wrapper = "cache"
```

Nextest asks the wrapper whether to reuse a successful result or execute the
original test command. Nextest executes misses itself, so process groups,
timeouts, retries, output capture, and cancellation retain their usual handling.
Retries and stress iterations force execution. Target runners and interceptors
bypass this prototype. Persistent list wrappers are rejected.

## Protocol

Stdin carries requests and stdout carries responses. Stderr is inherited for
diagnostics. Each message is JSON prefixed with a big-endian `u32` byte length,
with a maximum frame size of 4 MiB. Output travels in smaller frames. Readers and
writers operate independently, so a full output pipe cannot block requests from
being drained.

Requests use `{"id": 1, "request": {"type": "...", ...}}`. Responses use
`{"id": 1, "response": {"type": "...", ...}}`. IDs identify requests, and responses
may arrive out of order. An output response is followed by more output frames or
a final response with the same ID.

| Request | Fields | Response |
| --- | --- | --- |
| `hello` | `version: 1`, `workspace_root` | `ready` with `version: 1` |
| `lookup` | `binary`, `binary_id`, `test_name`, `args`, `cwd`, `force`, `capture` | `run`, or output frames followed by `hit` with `report` |
| `output` | `attempt`, `stream`, `data` | `accepted` |
| `complete` | `attempt`, `passed` | `recorded` with optional `report` |
| `abandon` | `attempt` | No response |

`attempt` references a lookup ID. `capture` is `split` or `combined`. Output
`stream` is `stdout`, `stderr`, or `combined`, and `data` is a JSON array of bytes.
Paths are absolute UTF-8 paths, as supplied by nextest. `args` excludes the binary.
The service receives its configured environment at startup. Per-test environment
tracking and command rewriting are outside this prototype's protocol.

`report` uses the existing validated `label` and optional `category` types, so it
follows the same presentation, recording, and replay path as file reports. No
report file is created for a persistent wrapper.

Successful executions upload their output before `complete`. The service must
persist the pass and output together before acknowledging it. A hit restores that
output into nextest's normal result. `--no-capture` forwards output as it arrives
and retains it for caching and recording. In this mode, executed tests see pipes
instead of inherited terminal descriptors. Split output preserves each stream's
bytes but does not preserve ordering between streams.

A service can return `error` with a `message`. Malformed messages, disconnects, and
invalid reports fail the affected attempt. Requests have a 30-second deadline,
paused during job suspension. Cancellation interrupts a pending request and
abandons its attempt. Closing stdin signals end of run. Nextest waits for the
service to exit, then kills and reaps it if it ignores EOF. The service must not
launch detached children.
