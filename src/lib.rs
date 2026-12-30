//! The Rust SDK of [Mothtrap](https://mothtrap.amedina.me), a self-hosted error tracker.
//!
//! It sends the errors, the panics and the log messages of an app to a Mothtrap server.
//!
//! ```no_run
//! use mothtrap::Options;
//!
//! // Keep the guard to the end of `main`. Its drop sends the queued events.
//! let _mothtrap = mothtrap::init(
//!     Options::new()
//!         .url("https://errors.example.com")
//!         .key("mts_...")
//!         .environment("production")
//!         .release(mothtrap::release!()),
//! );
//!
//! if let Err(error) = std::fs::read_to_string("prices.json") {
//!     mothtrap::capture_error(&error);
//! }
//! ```
//!
//! # The behavior in an app
//!
//! - The functions do nothing before [`init`], and they never panic into the app.
//! - A thread of the SDK sends the events. A capture never waits for the network.
//! - The SDK sends each panic. The panic hook from before also runs.
//! - The scrubber replaces secrets with `[Filtered]` before the send.
//!
//! # Features
//!
//! All the features are off by default:
//!
//! - `tracing`: a layer for `tracing`, in `integrations::tracing`.
//! - `log`: a logger for the `log` crate, in `integrations::log`.
//! - `tower`: a layer for `http` requests, in `integrations::tower`.
//! - `axum`: a layer for `axum`, in `integrations::axum`.
//! - `anyhow`: the function `capture_anyhow`.
//!
//! The [README](https://github.com/amedina068/mothtrap-rust#readme) has the options and the troubleshooting.

#![cfg_attr(docsrs, feature(doc_cfg))]

mod api;
mod busy;
mod client;
mod error;
mod event;
mod git;
mod limit;
mod logger;
mod options;
mod panic;
mod render;
#[cfg(feature = "tower")]
mod request;
mod rules;
mod scope;
mod scrub;
mod source;
mod stack;
#[cfg(test)]
mod testing;
mod time;
mod transport;
mod url;
mod value;

pub mod integrations;

#[cfg(feature = "anyhow")]
#[cfg_attr(docsrs, doc(cfg(feature = "anyhow")))]
pub use integrations::anyhow::capture_anyhow;

pub use api::*;
pub use event::*;
pub use options::{Options, RequestBody};
pub use scope::{Scope, Scoped};
#[doc(no_inline)]
pub use serde_json::{Map, Value, json};
pub use transport::{MemoryTransport, Transport};

/// The name of the SDK in the protocol.
const NAME: &str = "mothtrap.rust";
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The version of the Mothtrap protocol.
const PROTOCOL: &str = "1.4";

/// Locks a mutex. A panic of another thread does not stop the SDK.
fn lock<T: ?Sized>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A random number from 0 to 1.
fn random() -> f64 {
    // The first 48 bits of a UUID of version 4 are random.
    let bits = uuid::Uuid::new_v4().as_u64_pair().0 >> 16;
    bits as f64 / (1_u64 << 48) as f64
}

/// The examples of the README and of the docs. `cargo test --all-features` compiles them.
#[cfg(all(doctest, feature = "tracing", feature = "log", feature = "axum", feature = "anyhow"))]
mod examples {
    #[doc = include_str!("../README.md")]
    struct Readme;
    #[doc = include_str!("../docs/integrations.md")]
    struct Integrations;
}

/// Not a part of the public API. The tests of the SDK use it.
#[doc(hidden)]
pub mod __private {
    use crate::Event;
    use crate::scrub::Scrubber;

    /// Applies the rules as the server does.
    pub fn scrub_as_the_server(event: &mut Event, hide_emails: bool) {
        Scrubber::of_the_server(hide_emails).scrub(event);
    }

    /// Applies the default rules of the SDK.
    pub fn scrub(event: &mut Event) {
        Scrubber::new(&[], &[]).scrub(event);
    }
}
