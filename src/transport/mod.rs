//! Sends the events.

mod http;
mod proxy;
mod sender;
mod state;
mod worker;

use std::fmt;
use std::sync::{Arc, Mutex};

pub(crate) use http::Http;
pub(crate) use sender::{Integrations, Sender};
pub(crate) use state::State;
pub(crate) use worker::{Job, Output, Wait, Worker};

use crate::event::{Event, EventId};
use crate::lock;

/// A way to send the events. The default one sends them over HTTP to the Mothtrap server.
///
/// The SDK calls it from its own thread, after the scrubber and `before_send`. If it panics, the SDK loses the
/// event and continues.
pub trait Transport: Send + Sync + 'static {
    /// Sends one event.
    fn send(&self, id: EventId, event: &Event);
}

/// Keeps the events in memory. Use it in the tests of an app.
///
/// A clone has the same events.
///
/// ```
/// use std::time::Duration;
/// use mothtrap::{Level, MemoryTransport, Options};
///
/// let transport = MemoryTransport::new();
/// let _mothtrap = mothtrap::init(Options::new().transport(transport.clone()));
///
/// mothtrap::capture_message("The stock is low", Level::Warning);
///
/// mothtrap::flush(Duration::from_secs(5));
/// assert_eq!(transport.events().len(), 1);
/// ```
#[derive(Clone, Default)]
pub struct MemoryTransport {
    events: Arc<Mutex<Vec<(EventId, Event)>>>,
}

impl MemoryTransport {
    /// A transport with no events.
    pub fn new() -> Self {
        Self::default()
    }

    /// The events, in the order of the captures.
    pub fn events(&self) -> Vec<Event> {
        lock(&self.events).iter().map(|(_, event)| event.clone()).collect()
    }

    /// The ids of the events, in the order of the captures.
    pub fn ids(&self) -> Vec<EventId> {
        lock(&self.events).iter().map(|(id, _)| *id).collect()
    }

    /// Removes the events.
    pub fn clear(&self) {
        lock(&self.events).clear();
    }
}

impl fmt::Debug for MemoryTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryTransport")
            .field("events", &lock(&self.events).len())
            .finish()
    }
}

impl Transport for MemoryTransport {
    fn send(&self, id: EventId, event: &Event) {
        lock(&self.events).push((id, event.clone()));
    }
}
