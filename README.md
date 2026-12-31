# mothtrap-rust

The Rust SDK of [Mothtrap](https://mothtrap.amedina.me), a self-hosted error tracker. It sends the errors, the panics and the log messages of a Rust app to your Mothtrap server.

[crates.io](https://crates.io/crates/mothtrap) · [API docs](https://docs.rs/mothtrap) · [Mothtrap server](https://github.com/amedina068/mothtrap) · [Website](https://mothtrap.amedina.me) · [CLI](https://github.com/amedina068/mothtrap-cli) · [Protocol](https://github.com/amedina068/mothtrap-protocol) · Other SDKs: [PHP](https://github.com/amedina068/mothtrap-php), [Laravel](https://github.com/amedina068/mothtrap-laravel), [JavaScript](https://github.com/amedina068/mothtrap-js), [Python](https://github.com/amedina068/mothtrap-python), [Go](https://github.com/amedina068/mothtrap-go)

## Install

```sh
cargo add mothtrap
```

The features are off by default. Turn on the ones of your app:

| Feature | Effect |
|---|---|
| `tracing` | A layer for [`tracing`](https://docs.rs/tracing). |
| `log` | A logger for [`log`](https://docs.rs/log). It wraps the logger of your app. |
| `axum` | A layer for [`axum`](https://docs.rs/axum), with the route of each request. |
| `tower` | A layer for the other servers with [`tower`](https://docs.rs/tower) and `http`. |
| `anyhow` | `capture_anyhow`, with the backtrace of the error. |

For example:

```sh
cargo add mothtrap --features axum,tracing
```

## Quick start

1. In Mothtrap, open the **Keys** page of the project and copy the server key (`mts_...`). Mothtrap shows a server key one time. If you do not have the key, click **Rotate** to get a new one. The old key then stops.
2. Set the URL and the key in the environment of the app:

   ```sh
   export MOTHTRAP_URL=https://errors.example.com
   export MOTHTRAP_KEY=mts_...
   ```

3. Start the SDK at the top of `main`, and keep the guard:

   ```rust
   use mothtrap::Options;

   fn main() {
       let _mothtrap = mothtrap::init(
           Options::new()
               .environment("production")
               .release(mothtrap::release!()),
       );
       // The code of your app.
   }
   ```

4. Add the full names and the line numbers to your release build, in `Cargo.toml`:

   ```toml
   [profile.release]
   debug = "limited"
   ```

The SDK does not load a `.env` file. You can also give the URL and the key with `Options::url` and `Options::key`.

The SDK now sends each panic, also in threads and in `async` tasks. Capture the other errors with [`capture_error`](#send-events), or with [`tracing`](#tracing) or [`log`](#log).

CAUTION: Write `let _mothtrap = ...` and not `let _ = ...`. With `let _`, Rust drops the guard at once, and the SDK stops.

CAUTION: The server key is a secret. Keep it out of git and out of the front end.

## Make sure that it works

Put this program in `examples/mothtrap.rs`, and run `MOTHTRAP_DEBUG=1 cargo run --example mothtrap`:

```rust
fn main() {
    let _mothtrap = mothtrap::init(mothtrap::Options::new());
    mothtrap::capture_message("Mothtrap works", mothtrap::Level::Info);
}
```

The message is in the issues of the project after some seconds. If it is not there, read the lines with `[mothtrap]` and [Troubleshooting](#troubleshooting). A new key works after about 10 seconds.

## Frameworks and logs

### axum

Add the layer last, so that it also gets the errors of the other layers. The transaction of an event is the method and the route, for example `POST /orders/{id}`:

```rust,no_run
use std::net::SocketAddr;

use axum::{Router, routing::post};
use mothtrap::Options;

async fn create_order() -> &'static str {
    "done"
}

fn main() -> std::io::Result<()> {
    let _mothtrap = mothtrap::init(Options::new().environment("production"));
    tokio::runtime::Runtime::new()?.block_on(serve())
}

async fn serve() -> std::io::Result<()> {
    let app = Router::new()
        .route("/orders/{id}", post(create_order))
        .layer(mothtrap::integrations::axum::layer());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    // This form gives the address of the client to the SDK.
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
}
```

The layer sends no event for an answer with the status 500. Your handler knows the error, so capture it there:

```rust
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

struct AppError(anyhow::Error);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        mothtrap::capture_anyhow(&self.0);
        StatusCode::INTERNAL_SERVER_ERROR.into_response()
    }
}
```

### tower

For another server that uses `tower` and the `http` types, use `RequestLayer`. [Integrations](https://github.com/amedina068/mothtrap-rust/blob/main/docs/integrations.md#tower) has the example.

### tracing

```rust
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

let _mothtrap = mothtrap::init(mothtrap::Options::new());
tracing_subscriber::registry()
    .with(tracing_subscriber::fmt::layer())
    .with(mothtrap::integrations::tracing::layer())
    .init();
```

An `error!` becomes an event. A `warn!` and an `info!` become breadcrumbs. To send the type and the sources of an error, give it as a `dyn Error`:

```rust
fn report(failure: &std::io::Error) {
    let error: &(dyn std::error::Error + 'static) = failure;
    tracing::error!(error, order = 42, "The payment failed");
}
```

### log

Give the logger of your app to `SdkLogger`. For example, with `env_logger`, it is `env_logger::Builder::from_default_env().build()`:

```rust
use log::{LevelFilter, Log, SetLoggerError};
use mothtrap::integrations::log::SdkLogger;

fn install(logger: impl Log + 'static) -> Result<(), SetLoggerError> {
    SdkLogger::new(logger).install(LevelFilter::Info)
}
```

[Integrations](https://github.com/amedina068/mothtrap-rust/blob/main/docs/integrations.md) has the levels, the fields and the details of each feature.

## Identify the user

Call `set_user` in each request, after your authentication:

```rust
use mothtrap::User;

mothtrap::set_user(User::new(42).username("ana").field("plan", "pro"));
```

Your code decides. Each field that you give goes out: `id`, `email`, `username`, `name`, `ip_address` and your own fields. The SDK finds no user itself.

- Passwords, tokens, card numbers and other credentials become `[Filtered]`, also in nested fields.
- `set_user(None)` removes the user. The event keeps the IP address of the request.

CAUTION: Do not give a full row of a database to `field`. Each column of the row goes out. The SDK cannot know that a column with the name `pw_digest` is a secret.

### The IP address behind a proxy

If a proxy or a load balancer is in front of your app, the address of the connection is the address of the proxy. The SDK does not read `X-Forwarded-For`, because any client can write it.

In a layer that runs before the layer of the SDK, read the header of your proxy. Then put the address into the request as a [`ClientAddress`](https://docs.rs/mothtrap/latest/mothtrap/integrations/tower/struct.ClientAddress.html). An `ip_address` that you give to `set_user` wins.

## Send events

```rust
use mothtrap::{Breadcrumb, Level, User, json};

if let Err(error) = std::fs::read_to_string("prices.json") {
    mothtrap::capture_error(&error);
}

// Mothtrap groups the events of one template in one issue.
mothtrap::capture_message_with("Order {order} failed", Level::Warning, json!({"order": 42}));

mothtrap::add_breadcrumb(Breadcrumb::new("Cart loaded").category("app").data("items", 3));
mothtrap::set_user(User::new(42));
mothtrap::set_tag("tenant", "acme");
mothtrap::set_context("order", json!({"id": 42}));

// These changes apply only to the events in the closure.
mothtrap::with_scope(|scope| {
    scope.set_fingerprint(["payments", "{{ default }}"]);
    mothtrap::capture_message("The payment provider is slow", Level::Warning);
});
```

| Function | Effect |
|---|---|
| `init(options)` | Starts the SDK. Returns the guard. A second call replaces the client. |
| `capture_error(&error)` | Sends an error and its sources. For a `Box<dyn Error>`, write `&*error`. |
| `capture_anyhow(&error)` | Sends an `anyhow::Error`. Needs the feature `anyhow`. |
| `capture_message(text, level)` | Sends a message. |
| `capture_message_with(template, level, params)` | Sends a message with parameters. |
| `capture_event(event)` | Sends an event that you made. |
| `add_breadcrumb(breadcrumb)` | Adds a step before the next event. |
| `set_user`, `set_tag`, `set_context`, `set_extra`, `set_fingerprint`, `set_transaction`, `set_level` | Change the current scope. |
| `with_scope(\|scope\| ...)` | Runs a closure with a copy of the current scope. |
| `with_isolated_scope(\|scope\| ...)` | Runs a closure with a clean scope, for one job. |
| `isolated(future)` | Gives a clean scope to a future, for one task. |
| `Scope::current()`, `Scope::global()` | The current scope, and the scope of the whole process. |
| `flush(timeout)` | Sends the queued events now. Returns `false` when the time is over. |
| `close(timeout)` | Sends the queued events, then stops the SDK. |
| `last_event_id()` | The id of the last event. |

A capture returns the id of the event, or `None` when the SDK does not take it. The functions do nothing before `init`, and they never panic into the app.

A Rust error has no stack, so the event shows the stack of the call to `capture_error`. Capture an error near the place that made it.

### Jobs, threads and tasks

Each thread has its own scope, and each request of the `tower` and `axum` layers too. An `async` task moves between threads, so give it a scope with `isolated`:

```rust
async fn send_mail(order: u32) {
    mothtrap::set_transaction("send_mail");
    mothtrap::set_tag("order", order);
    // The work of the task.
}

async fn checkout() {
    tokio::spawn(mothtrap::isolated(send_mail(42)));
}
```

To keep the data of the request in a new task or in a new thread, use the current scope:

```rust
use mothtrap::Scope;

async fn checkout() {
    tokio::spawn(Scope::current().wrap(async {
        // The work of the task.
    }));

    let scope = Scope::current();
    std::thread::spawn(move || {
        scope.run(|| {
            // The work of the thread.
        })
    });
}
```

For a job in a worker thread, use `with_isolated_scope`.

### The end of the process

The drop of the guard sends the queued events and waits 2 seconds at most for the send (`shutdown_timeout`). While the SDK prepares the events, it waits 3 seconds more at most. Some ends of a process drop no guard:

- `std::process::exit` and a signal such as `SIGTERM`. Call `mothtrap::close(timeout)` before the exit, or in your signal handler.
- `panic = "abort"`. Then the panic hook sends the events before the process ends.

In an `async` app, start the SDK in `main` before the runtime. `flush` and `close` stop the thread that calls them, so call them with `spawn_blocking` in a task.

### Tests of your app

To send nothing in the tests, set `MOTHTRAP_ENABLED=false`. To read the events, use `MemoryTransport`:

```rust
use std::time::Duration;

use mothtrap::{MemoryTransport, Options};

// The code of your app.
fn checkout() {
    mothtrap::capture_error(&std::io::Error::other("The bank refused the card"));
}

let memory = MemoryTransport::new();
let _mothtrap = mothtrap::init(Options::new().transport(memory.clone()).panic_hook(false));
checkout();
mothtrap::flush(Duration::from_secs(5));
assert_eq!(memory.events()[0].exceptions[0].kind.as_deref(), Some("std::io::Error"));
```

The client belongs to the process, and `cargo test` runs the tests of one file at the same time. So use one test for each file, or a lock.

## Options

`Options` is a builder. Each option has a method with its name.

| Option | Default | Effect |
|---|---|---|
| `url` | `MOTHTRAP_URL` | The base URL of the Mothtrap server. See [HTTPS and internal hosts](#https-and-internal-hosts). |
| `key` | `MOTHTRAP_KEY` | The server key of the project. |
| `enabled` | `MOTHTRAP_ENABLED`, else `true` | `false` turns off all sends. |
| `environment` | `MOTHTRAP_ENVIRONMENT`, else `production` | The environment of the events. |
| `release` | `MOTHTRAP_RELEASE`, else the commit of `.git/HEAD` | The release of the events. `mothtrap::release!()` gives `name@version` of your crate. |
| `dist` | none | The build of the release. |
| `server_name` | the host name | The server name in the events. |
| `tag` | none | A tag for all the events. You can call it more than one time. |
| `debug` | `MOTHTRAP_DEBUG`, else `false` | Logs the cause for each event that does not go out. |
| `min_level` | none | The lowest level that goes out. |
| `ignore_errors` | none | Types: `OrderError`, `shop::orders::OrderError` or `OrderError::NotFound`. |
| `ignore_messages` | none | Parts of the message. |
| `ignore_transactions` | none | Transaction names, for example `GET /health`. `*` matches each text. |
| `ignore_loggers` | none | Targets of log calls. Their children count too. `*` matches each text. |
| `sample_rate` | `1.0` | The share of the events that go out, from 0 to 1. |
| `before_send` | none | A function that changes an event, or drops it with `None`. If it panics, the SDK drops the event. |
| `before_breadcrumb` | none | A function that changes a breadcrumb, or drops it with `None`. |
| `max_breadcrumbs` | `50` | The breadcrumbs that an event keeps, from 0 to 100. |
| `send_user_ip` | `true` | Adds the [IP address](#the-ip-address-behind-a-proxy) of the client to the user. |
| `request_body` | `Never` | `Never`, `Small` (10 KiB or less) or `Always` (64 KiB or less). The SDK sends only JSON and forms, and never a file. |
| `request_headers` | none | More request headers to send. |
| `scrub` | `true` | Replaces secrets with `[Filtered]` before the send. |
| `scrub_fields` | none | More key names to filter. |
| `scrub_allow` | none | Exact key names that the scrubber keeps, for example `session_type`. |
| `attach_stacktrace` | `false` | Adds the call stack to a message. |
| `context_lines` | `5` | The source lines before and after each frame line, from 0 to 5. The source must be on the disk of the server. |
| `in_app_include` | none | Module or path prefixes of the frames that are in your app. |
| `in_app_exclude` | none | Module or path prefixes of the frames that are not in your app. It wins over `in_app_include`. |
| `project_root` | the folder of the build | Frame paths are relative to this folder. |
| `panic_hook` | `true` | Installs a panic hook that sends each panic and then calls the hook from before. |
| `shutdown_timeout` | 2 seconds | The longest wait of the guard to send the queued events. While the SDK prepares them, the guard waits 3 seconds more at most. With `Duration::ZERO`, the guard never waits. |
| `timeout` | 5 seconds | The time limit of one request. The maximum is 10. |
| `max_retries` | `3` | The retries of one batch. |
| `max_retry_wait` | 10 seconds | The longest `Retry-After` before a retry. For a longer time, the SDK drops the batch. |
| `outage_pause` | 60 seconds | The length of the outage pause. The minimum is 1. |
| `max_queue_size` | `500` | The events that the queue keeps. A full queue drops the new events. |
| `max_queue_bytes` | 10 MiB | The bytes that the queue keeps. |
| `compress` | `true` | Compresses a body larger than 1 KiB with gzip. |
| `logger` | stderr | A function that gets the log lines of the SDK. |
| `transport` | the HTTP transport | An object with the trait `Transport`, for example `MemoryTransport`. |

### HTTPS and internal hosts

The URL must start with `https://`, because each request has the server key. The SDK accepts `http://` only for these hosts:

- `localhost`, and a name with no dot, for example the Docker Compose service `http://mothtrap:8080`.
- A name that ends in `.localhost`, `.test`, `.internal` or `.local`.
- A loopback or private address: `127.0.0.0/8`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `::1` and `fc00::/7`.

Link-local addresses (`169.254.0.0/16`, `fe80::/10`) need `https://`. The SDK does no DNS lookup for this check. If a name with no dot goes to a public address in your network, use `https://`. The URL must have no user name and no password.

The SDK uses the certificates of the operating system. It obeys `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY`.

## Choose what to report

```rust
use mothtrap::{Level, Options};

let options = Options::new()
    .min_level(Level::Warning)
    .ignore_errors(["OrderError::NotFound"])
    .ignore_messages(["Broken pipe"])
    .ignore_transactions(["GET /health", "* /internal/*"])
    .ignore_loggers(["hyper"]);
```

The rules apply to automatic and to manual captures. For a rule of your own, use `before_send`:

```rust
use mothtrap::Options;

let options = Options::new().before_send(|event| {
    let is_expected = event.tags.get("expected").is_some_and(|value| value == "true");
    (!is_expected).then_some(event)
});
```

If an event is missing, set `MOTHTRAP_DEBUG=1` and read the cause in the log.

## Privacy defaults

By default, the SDK does not send:

- The request body, the cookies and the environment variables.
- Request headers that are not in this list: `Accept`, `Accept-Language`, `Content-Type`, `Content-Length`, `Host`, `Origin`, `Referer`, `User-Agent` and `X-Request-Id`.
- The local variables. Rust cannot read them.

The IP address of the client goes out. To turn it off, set `send_user_ip(false)`.

The scrubber replaces passwords, tokens, API keys, card numbers and email addresses with `[Filtered]`, in keys and in text.

- The scrubber cannot find each secret, for example a short token in a URL path. Remove it in `before_send`.
- In the user that you give, email addresses and phone numbers stay. See [Identify the user](#identify-the-user).
- `scrub_allow` applies everywhere. Never give it the name of a credential.

[Privacy](https://github.com/amedina068/mothtrap-rust/blob/main/docs/privacy.md) has all the rules. [Event data](https://github.com/amedina068/mothtrap-rust/blob/main/docs/event-data.md) has the content and the size limits of an event.

## When Mothtrap is down

The SDK sends from its own thread, so your app does not wait. It tries a failed batch again, 3 times at most. Then it drops the events and sends nothing for 60 seconds (`outage_pause`). The events of this pause are lost, and the log has one line.

[Sending](https://github.com/amedina068/mothtrap-rust/blob/main/docs/sending.md) has the action for each answer of the server.

## Troubleshooting

The SDK writes its problems to stderr with the prefix `[mothtrap]`. To send the lines to your own log, use the option `logger`.

| Log line, code or problem | Fix |
|---|---|
| "The SDK has no URL or no key" | Set `MOTHTRAP_URL` and `MOTHTRAP_KEY`, or give `url` and `key` to `Options`. |
| `missing_key`, `malformed_key` | Use the server key. It starts with `mts_`, or with `rbs_` if it is old. |
| `invalid_key` | The key is wrong or rotated. Rotate the key on the Keys page, then use the new key. |
| `key_disabled` | Enable the key on the Keys page, or use another key. |
| "The key is a browser key" | Use the server key (`mts_`). |
| "The key has a space, a control character or a non-ASCII character" | Copy the key again, with no line break. |
| `server_key_in_browser` | Find the proxy that adds an `Origin` header to the request. |
| `unknown_version`, or a `404` that is not from Mothtrap | Correct `MOTHTRAP_URL`, or update a server older than v0.4.0. |
| "The URL must start with https://" | Use `https://`, or an [internal host](#https-and-internal-hosts). |
| `rate_limited`, or "The server ... limits the events" | Raise the limit of the key, or lower `sample_rate`. |
| "The send to ... failed" | Read the cause in the line. The SDK sends again after the pause. |
| "The SDK stopped before it sent ..." | Read the cause in the line. If the server is slow, or if the first stack trace of a large program takes more than 3 seconds, raise `shutdown_timeout`. |
| "The queue of the SDK is full" | Lower `sample_rate`, or raise `max_queue_size` or `max_queue_bytes`. |
| The SDK sends nothing at all | Write `let _mothtrap = mothtrap::init(...)`. With `let _ = ...`, the SDK stops at once. |
| An event is missing | Set `MOTHTRAP_DEBUG=1`, and read the cause. |
| The frames have no line | Set `debug = "limited"` in `[profile.release]`, and do not remove the debug data with `strip`. |
| The frames have no source lines | The source is not on the disk of the server. The line and the function are there. |
| The type of an error is `Error` | The SDK cannot read the type of this `dyn Error`. Capture the concrete error, or give it a `Debug` output that starts with its name. |
| The build of `aws-lc-sys` fails | Install a C compiler. See [Support](#support). |
| A request has no transaction | Add the layer with `Router::layer`, and not around the router. |

## Support

| SDK | Rust | Protocol | Oldest Mothtrap server |
|---|---|---|---|
| 0.1 | 1.88 or later | 1.4 | v0.4.0 |

An increase of the minimum Rust version is a minor release. The SDK has no `unsafe` code.

The build needs a C compiler and the headers of the C library, because the TLS library [`aws-lc-rs`](https://aws.github.io/aws-lc-rs/requirements/) compiles C code. If the build of `aws-lc-sys` fails, install them:

| System | Command |
|---|---|
| Debian, Ubuntu | `apt-get install build-essential` |
| Alpine | `apk add gcc musl-dev` |
| macOS | `xcode-select --install` |
| Windows | Install the [Build Tools for Visual Studio](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the C++ tools. |

The official images `rust`, `rust:slim` and `rust:alpine` have these packages. The build needs no CMake.

## More

- [Changelog](https://github.com/amedina068/mothtrap-rust/blob/main/CHANGELOG.md)
- [Contributing](https://github.com/amedina068/mothtrap-rust/blob/main/CONTRIBUTING.md) and [releases](https://github.com/amedina068/mothtrap-rust/blob/main/docs/RELEASING.md)
- [Security](https://github.com/amedina068/mothtrap-rust/blob/main/SECURITY.md)

## License

MIT. See [LICENSE](https://github.com/amedina068/mothtrap-rust/blob/main/LICENSE).
