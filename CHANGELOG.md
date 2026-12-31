# Changelog

All notable changes to the `mothtrap` crate are in this file. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The crate uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed

- At the end of a process, the guard and the panic hook wait 3 seconds more at most while the SDK prepares the events. The first stack trace of a process can take 2 seconds, so a short program can lose its event. The time for the send stays 2 seconds (`shutdown_timeout`). With `Duration::ZERO`, there is still no wait. `flush` and `close` do not change.

## [0.1.0] - 2026-12-29

The first release. It uses protocol 1.4 and needs Rust 1.88 or later.

### Added

- `init` with the builder `Options`, and a guard that sends the queued events at its drop.
- `capture_error`, `capture_message`, `capture_message_with` and `capture_event`.
- A panic hook that sends each panic and then calls the hook of the app. With `panic = "abort"`, it sends the event before the process ends.
- Scopes for a thread, a closure and a future, with the user, tags, contexts, breadcrumbs and more.
- A background thread that sends batches, with retries, an outage pause and a queue with a limit.
- The scrubber with the rules of the Mothtrap server.
- The type of an error with its enum variant, its sources, and frames with source lines.
- The features `tracing`, `log`, `tower`, `axum` and `anyhow`.
- `MemoryTransport` for the tests of an app.
