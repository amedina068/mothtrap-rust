# Sending

The SDK sends from its own thread with the name `mothtrap`. The thread starts with the first event. It sends a batch at 50 events, at 1 MiB of JSON, 5 seconds after the first event, or at `flush`.

## Answers of the server

| Answer | What the SDK does |
|---|---|
| `202`, `422` | Done. It never sends a rejected event again. |
| A network error, a timeout, `408`, `500`, `502`, `503`, `504` | Tries again 3 times, after a random wait of up to 1, 2 and 4 seconds, or after `Retry-After`. Then an outage pause starts. |
| Another `5xx`, for example `522` of a proxy | Starts an outage pause. |
| A `2xx` or a redirect that is not from Mothtrap | Starts an outage pause. The SDK never follows a redirect. |
| `401`, `403`, `404`, `405` with no Mothtrap error code | Starts an outage pause. |
| `401`, `403`, `404`, `405` with a Mothtrap error code | Turns off for 10 minutes and logs one error. |
| `429` | Waits for `Retry-After` when it is `max_retry_wait` or less, then tries again. For a longer time, it drops the batch and the new events until the end of the time. |
| `413` | Splits the batch in two halves one time. |
| `400`, `415` | Drops the batch and logs one error. |

The requests and the waits of one batch take 15 seconds at most.

## The outage pause

1. The SDK drops the events in the queue. It never sends them later.
2. During the pause, it drops each new event and opens no connection.
3. After the pause, the next send is one request with no retry. If it fails, a new pause starts.

If the server asks for a longer wait, the longer wait applies. The start of a pause writes one line:

```text
[mothtrap] The send to errors.example.com failed. The cause is the answer 503 cannot_store. The SDK drops all events for 60 seconds.
```

## The end of the process

The drop of the guard waits for `shutdown_timeout` at most. The default is 2 seconds. The time starts when the events are ready. While the SDK prepares the events, the guard waits 3 seconds more at most. So the longest wait is 5 seconds by default. The wait ends when the queue is empty. With `Duration::ZERO`, or during a pause, the guard does not wait. If your platform stops a process after less time, call `mothtrap::close(timeout)` at the end of `main`. If events are left, the SDK writes one line:

```text
[mothtrap] The SDK stopped before it sent 3 events to errors.example.com. The cause is a timeout. The SDK does not send them later.
```

`std::process::exit` drops no guard. Call `mothtrap::close(timeout)` before it. The time of `close` and of `flush` includes all the work of the SDK, and the SDK adds no time to it.

The first stack trace of a process is slow, because the SDK reads the debug information of the program from the disk. For a debug build of 100 MB, this took 0.5 to 2 seconds on a busy computer. The work runs on the thread of the SDK, so the app does not wait for it. At the end of the process, the guard waits 3 seconds more at most for this work. If the work takes more time, raise `shutdown_timeout`.

After a `fork`, the child has no thread of the SDK. If your app forks, call `init` in the child, and not in the parent.

## The work in the thread of your app

A capture reads the addresses of the stack, the type, the text and the sources of the error, and the data of the scope. It also runs `before_breadcrumb` and the `Display`, `Debug` and `Serialize` code of your types. It stops at the limits of [Event data](event-data.md#limits), so a large value costs little time and memory.

The thread of the SDK does the slow work. It finds the names and the lines of the stack, reads the source lines, removes the secrets, runs `before_send` and sends the event.

- A capture returns the id of the event before `before_send` runs. So the id can be of an event that `before_send` then drops.
- A panic holds its thread only with `panic = "abort"`.

## TLS

The SDK uses `rustls` with the `aws-lc-rs` provider and the certificates of the operating system. It gives the provider to its own HTTP client only. It never installs a provider for the process.

If another crate of your app uses `rustls` with the `ring` provider only, `rustls` finds two providers in the program. Then it cannot choose one itself. Call `rustls::crypto::ring::default_provider().install_default()` in `main`, or give the provider to your client.
