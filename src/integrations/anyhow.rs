//! Captures the errors of the `anyhow` crate.

use std::backtrace::BacktraceStatus;
use std::error::Error;
use std::panic::Location;

use crate::client::{self, Capture};
use crate::error::{describe_source, source_of};
use crate::event::{EventId, Level, Mechanism};
use crate::scope::{Place, Scope};
use crate::stack::Stack;
use crate::value;

/// The text of a backtrace has about 200 characters for each frame.
const MAX_BACKTRACE: usize = 256 * 1024;

/// Captures an [`anyhow::Error`] and its sources.
///
/// With `RUST_BACKTRACE=1` or `RUST_LIB_BACKTRACE=1`, the error has a backtrace, and the event shows the place that
/// made the error. If it has none, the event shows the place of this call.
///
/// ```
/// use anyhow::Context as _;
///
/// fn load() -> anyhow::Result<String> {
///     std::fs::read_to_string("/no/such/file").context("The app cannot read its options")
/// }
///
/// if let Err(error) = load() {
///     mothtrap::capture_anyhow(&error);
/// }
/// ```
#[track_caller]
pub fn capture_anyhow(error: &anyhow::Error) -> Option<EventId> {
    let place = Place::from(Location::caller());
    let client = client::current()?;
    let backtrace = error.backtrace();
    let stack = (client.is_enabled() && backtrace.status() == BacktraceStatus::Captured)
        .then(|| value::display(backtrace, MAX_BACKTRACE))
        .flatten()
        .map(Stack::from_text);
    let scope = Scope::current();
    let capture = Capture {
        stack,
        ..Capture::new(&scope, Level::Error, Mechanism::new("generic", true), place)
    };
    let error: &(dyn Error + 'static) = error.as_ref();
    client.capture_error(|| (describe_source(error), source_of(error)), capture)
}
