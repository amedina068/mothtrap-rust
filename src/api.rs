//! The functions that an app calls.

use std::error::Error;
use std::fmt;
use std::panic::Location;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use crate::client::{self, Capture, Client};
use crate::error::{describe, source_of};
use crate::event::{Breadcrumb, Event, EventId, Level, Mechanism, Message, User};
use crate::options::Options;
use crate::panic;
use crate::scope::{Place, Scope, Scoped};
use crate::transport::Wait;

/// Starts the SDK. Keep the result until the end of `main`.
///
/// The drop of the guard sends the queued events. It waits for [`shutdown_timeout`](Options::shutdown_timeout), and 3
/// seconds more at most while the SDK prepares the events. A second call replaces the
/// client, and each guard closes its own client.
///
/// With no URL or no key, the SDK writes one line to stderr and sends nothing. It never stops the app.
///
/// ```
/// use mothtrap::Options;
///
/// fn main() {
///     let _mothtrap = mothtrap::init(
///         Options::new()
///             .environment("production")
///             .release(mothtrap::release!()),
///     );
///     // The code of the app.
/// }
/// ```
///
/// In an `async` app, call `init` before the runtime starts, or at the start of `main`.
pub fn init(options: Options) -> Guard {
    let client = Arc::new(Client::new(options.with_env(&|name| std::env::var(name).ok())));
    if client.options().panic_hook && client.is_enabled() {
        client.add_integration("panic");
        panic::install();
    }
    client::replace(Some(Arc::clone(&client)));
    Guard { client }
}

/// Sends the queued events at its drop. [`init`] makes it.
///
/// `std::process::exit` runs no drop. Call [`close`] before it.
#[must_use = "the drop of the guard stops the SDK. Write `let _mothtrap = mothtrap::init(...)`"]
pub struct Guard {
    client: Arc<Client>,
}

impl fmt::Debug for Guard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Guard").finish_non_exhaustive()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.client.close(self.client.wait_at_the_end());
        client::remove(&self.client);
    }
}

/// Captures an error and its sources. Returns the id of the event, or `None` when the SDK does not send it.
///
/// The type of the event is the name of the type, with the variant of an enum: `OrderError::NotFound`. The stack is
/// the stack of this call, because a Rust error has no stack.
///
/// ```
/// # fn pay() -> Result<(), std::io::Error> { Err(std::io::Error::other("no connection")) }
/// if let Err(error) = pay() {
///     mothtrap::capture_error(&error);
/// }
/// ```
///
/// A `Box<dyn Error>` needs `&*error`.
#[track_caller]
pub fn capture_error<E: Error + ?Sized>(error: &E) -> Option<EventId> {
    let place = Place::from(Location::caller());
    let client = client::current()?;
    let scope = Scope::current();
    let capture = Capture::new(&scope, Level::Error, Mechanism::new("generic", true), place);
    client.capture_error(|| (describe(error), source_of(error)), capture)
}

/// Captures a message.
///
/// ```
/// use mothtrap::Level;
///
/// mothtrap::capture_message("The stock is low", Level::Warning);
/// ```
///
/// The server groups the messages by their text. For a text with values, use [`capture_message_with`].
#[track_caller]
pub fn capture_message(message: impl Into<String>, level: Level) -> Option<EventId> {
    let place = Place::from(Location::caller());
    let client = client::current()?;
    send_message(&client, Message::new(message), level, place)
}

/// Captures a message with parameters. The server groups the messages by the template.
///
/// A placeholder such as `{order}` takes its value from `params`: a struct, a map or [`json!`](crate::json).
///
/// ```
/// use mothtrap::{Level, json};
///
/// mothtrap::capture_message_with("Order {order} is late", Level::Warning, json!({"order": 42}));
/// ```
#[track_caller]
pub fn capture_message_with(template: &str, level: Level, params: impl Serialize) -> Option<EventId> {
    let place = Place::from(Location::caller());
    let client = client::current()?;
    let message = client.message(template, &params);
    send_message(&client, message, level, place)
}

fn send_message(client: &Client, message: Message, level: Level, place: Place) -> Option<EventId> {
    let scope = Scope::current();
    client.capture_message(Capture {
        message: Some(message),
        ..Capture::new(&scope, level, Mechanism::default(), place)
    })
}

/// Captures an event that the app made. The data of the scope goes into its empty fields.
///
/// ```
/// use mothtrap::{Event, Exception, Level};
///
/// let mut event = Event::new(Level::Error);
/// event.exceptions.push(Exception::new("PaymentError", "The bank refused the card"));
/// mothtrap::capture_event(event);
/// ```
pub fn capture_event(event: Event) -> Option<EventId> {
    client::current()?.capture_event(event, &Scope::current())
}

/// Adds a step to the current scope. An event has the last 50 steps.
pub fn add_breadcrumb(breadcrumb: Breadcrumb) {
    Scope::current().add_breadcrumb(breadcrumb);
}

/// Runs a change of the current scope when the SDK is on.
fn change(work: impl FnOnce(&Scope)) {
    if client::current().is_some() {
        work(&Scope::current());
    }
}

/// Sets the user of the current scope. `None` removes it.
pub fn set_user(user: impl Into<Option<User>>) {
    change(|scope| scope.set_user(user));
}

/// Sets a tag in the current scope: a short text for the search.
pub fn set_tag(key: impl Into<String>, value: impl fmt::Display) {
    change(|scope| scope.set_tag(key, value));
}

/// Sets a group of data in the current scope. The value is a struct or a map.
///
/// ```
/// use mothtrap::json;
///
/// mothtrap::set_context("order", json!({"id": 42, "total": 99.5}));
/// ```
pub fn set_context(name: impl Into<String>, context: impl Serialize) {
    change(|scope| scope.set_context(name, context));
}

/// Sets a value in the current scope.
pub fn set_extra(key: impl Into<String>, value: impl Serialize) {
    change(|scope| scope.set_extra(key, value));
}

/// Sets the group of the events of the current scope. `{{ default }}` is the group that the server makes.
pub fn set_fingerprint(parts: impl IntoIterator<Item = impl Into<String>>) {
    change(|scope| scope.set_fingerprint(parts));
}

/// Sets the name of the operation in the current scope, for example `POST /orders/{id}`.
pub fn set_transaction(name: impl Into<String>) {
    change(|scope| scope.set_transaction(name));
}

/// Sets the level of the events of the current scope. `None` removes it.
pub fn set_level(level: impl Into<Option<Level>>) {
    change(|scope| scope.set_level(level));
}

/// Runs a closure with a copy of the current scope. The changes end with the closure.
///
/// ```
/// # let error = std::io::Error::other("no connection");
/// mothtrap::with_scope(|scope| {
///     scope.set_tag("step", "payment");
///     mothtrap::capture_error(&error);
/// });
/// ```
pub fn with_scope<T>(work: impl FnOnce(&Scope) -> T) -> T {
    let scope = Scope::current().fork();
    scope.run(|| work(&scope))
}

/// Runs a closure with a clean scope, for one job. No data of another job goes into its events.
///
/// ```
/// mothtrap::with_isolated_scope(|scope| {
///     scope.set_transaction("send_mail");
///     // The code of the job.
/// });
/// ```
pub fn with_isolated_scope<T>(work: impl FnOnce(&Scope) -> T) -> T {
    let scope = Scope::new();
    scope.run(|| work(&scope))
}

/// Gives a clean scope to a future, for example to a task.
///
/// ```no_run
/// # async fn send_mail() {}
/// # async fn example() {
/// tokio::spawn(mothtrap::isolated(async {
///     mothtrap::set_transaction("send_mail");
///     send_mail().await;
/// }));
/// # }
/// ```
pub fn isolated<F: Future>(future: F) -> Scoped<F> {
    Scope::new().wrap(future)
}

/// Sends the queued events now. Returns `false` when the time is over.
///
/// It stops the thread that calls it. In an `async` app, call it with `spawn_blocking`.
pub fn flush(timeout: Duration) -> bool {
    client::current().is_none_or(|client| client.flush(Wait::exact(timeout)))
}

/// Sends the queued events, then stops the SDK. Returns `false` when the time is over.
///
/// Call it before `std::process::exit`, which does not drop the guard of [`init`].
pub fn close(timeout: Duration) -> bool {
    let Some(client) = client::current() else {
        return true;
    };
    let is_done = client.close(Wait::exact(timeout));
    client::remove(&client);
    is_done
}

/// The id of the last event of the current scope, else the last one of the process. Show it on an error page.
pub fn last_event_id() -> Option<EventId> {
    Scope::current()
        .last_event_id()
        .or_else(|| client::current()?.last_event_id())
}

/// The name and the version of your crate, for example `shop@1.4.0`. Give it to [`Options::release`].
///
/// ```
/// let options = mothtrap::Options::new().release(mothtrap::release!());
/// ```
#[macro_export]
macro_rules! release {
    () => {
        concat!(env!("CARGO_PKG_NAME"), "@", env!("CARGO_PKG_VERSION"))
    };
}
