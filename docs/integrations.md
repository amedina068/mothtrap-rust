# Integrations

Each integration has a Cargo feature. All the features are off by default.

## The panic hook

`init` installs a panic hook. It sends the panic, and then it calls the hook from before. So Rust still writes its message to stderr.

| Panic | Level | When the event goes out |
|---|---|---|
| In the `main` thread | `fatal` | At the drop of the guard. |
| In another thread, or in a task with a scope | `error` | From the thread of the SDK. The panic does not wait. |
| With `panic = "abort"` | `fatal` | In the hook, before the process ends. It has the same [limits](sending.md#the-end-of-the-process) as the guard. |

- If your app installs its own hook, install it before `init`. A later hook replaces the hook of the SDK, unless it calls the hook from before.
- The hook also runs for a panic that your code catches with `catch_unwind`. To send no panic, set `panic_hook(false)`.
- A panic inside `before_send`, `Display`, `Debug` or `Serialize` that the SDK calls makes no event. Rust still writes its message.

## tracing

Feature: `tracing`.

```rust
use mothtrap::integrations::tracing::layer;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::layer::SubscriberExt as _;

let subscriber = tracing_subscriber::registry()
    .with(tracing_subscriber::fmt::layer())
    .with(layer().event_level(LevelFilter::WARN).breadcrumb_level(LevelFilter::DEBUG));
```

- The default levels are `ERROR` for an event and `INFO` for a breadcrumb. `LevelFilter::OFF` turns one of them off.
- A field of the type `&(dyn Error + 'static)` gives the exceptions of the event: the type, the text and the sources. The first such field counts. A field with `%error` or `?error` is a text.
- The other fields go into the context `fields`. The fields of the spans go into the context `spans`, with the names of the spans in `path`.
- The target is the logger of the event. `ignore_loggers` reads it.
- If your app captures an error and then logs the same error, the SDK sends one event. See [Event data](event-data.md#one-error-one-event).
- A filter of the whole subscriber, for example an `EnvFilter` with the level `error`, also takes the breadcrumbs from the SDK. To filter only the output, give the filter to the output layer with `with_filter`.
- With the bridge of `tracing-log`, a line of the `log` crate has its own target and line.

## log

Feature: `log`.

```rust
use log::{LevelFilter, Log, SetLoggerError};
use mothtrap::integrations::log::SdkLogger;

fn install(logger: impl Log + 'static) -> Result<(), SetLoggerError> {
    SdkLogger::new(logger)
        .event_level(LevelFilter::Warn)
        .breadcrumb_level(LevelFilter::Debug)
        .install(LevelFilter::Info)
}
```

- `log` has one logger for the process. `SdkLogger` gives each line to the logger of your app first.
- The level of `install` is the lowest level that the logger of your app needs. The SDK keeps the levels that it needs.
- The default levels are `Error` for an event and `Info` for a breadcrumb. `LevelFilter::Off` turns one of them off.
- `log::error!(error:err = failure; "No payment")` gives the exceptions of the event. Your app needs the feature `kv_std` of `log` for this form.
- The other fields go into the context `fields`.

Use `tracing` or `log`, and not both. If your app has `tracing-log`, use only `tracing`.

## tower

Feature: `tower`. The layer works with each `Service<http::Request<B>>`.

```rust
use mothtrap::integrations::tower::RequestLayer;
use tower::ServiceBuilder;

async fn answer(_: http::Request<String>) -> Result<http::Response<String>, std::convert::Infallible> {
    Ok(http::Response::new("done".to_owned()))
}

let service = ServiceBuilder::new().layer(RequestLayer::new()).service_fn(answer);
```

- Each request has a clean scope. The scope is the current one each time that a thread polls the request.
- An event has the method, the URL, the query, the headers of the allow list and the ids of the header `traceparent`.
- A panic in the handler becomes an event, and then it continues as before.
- The layer sends no event for an answer with an error status, or for an error of the service.
- The body of the answer runs after the end of the scope. An event of a streamed body has no request.
- The layer does not know the route. Call `set_transaction` in your router.

### The body

The option `request_body` selects the bodies that go out. The layer does not read the body itself. `RequestLayer::new().record_body()` copies the bytes while your app reads them. Then the type of the body is `RecordedBody<B>`.

If the app did not read all the body before the event, the event has no body and `body_omitted` is `not_read`.

### The address of the client

`tower` has no address. Put a `ClientAddress` into the extensions of the request, before the layer of the SDK:

```rust
use mothtrap::integrations::tower::ClientAddress;

let mut request = http::Request::new(());
request.extensions_mut().insert(ClientAddress([203, 0, 113, 7].into()));
```

## axum

Feature: `axum`, for axum 0.8. It turns on `tower`.

```rust
use axum::{Router, routing::get};

let app: Router = Router::new()
    .route("/orders/{id}", get(|| async { "an order" }))
    .layer(mothtrap::integrations::axum::layer());
```

- The transaction is the method and the route, for example `GET /orders/{id}`. A request with no route has no transaction.
- `Router::layer` applies to the routes that you added before it. So call it last.
- The address comes from `into_make_service_with_connect_info::<SocketAddr>()`, or from a `ClientAddress`.
- The layer copies the body when `request_body` is not `Never`.
- An extractor such as `Json` that refuses a request makes no event.

## anyhow

Feature: `anyhow`.

```rust
use anyhow::Context as _;

fn load() -> anyhow::Result<String> {
    std::fs::read_to_string("prices.json").context("The app cannot read the prices")
}

if let Err(error) = load() {
    mothtrap::capture_anyhow(&error);
}
```

- With `RUST_BACKTRACE=1` or `RUST_LIB_BACKTRACE=1`, `anyhow` keeps the stack of the place that made the error. The event then shows this stack.
- A text from `context` has the type `Error`, because `anyhow` hides its type.

## Other frameworks

For a framework with no integration, use `with_isolated_scope` or `isolated` for each request or job. Then call `set_transaction` and `set_context`.
