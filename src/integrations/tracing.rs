//! A layer for [`tracing`](https://docs.rs/tracing).

use std::error::Error;
use std::fmt::Debug;

use serde_json::{Map, Value};
use tracing_core::field::{Field, Visit};
use tracing_core::span::{Attributes, Id, Record};
use tracing_core::{Event, LevelFilter, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

use super::record::{Call, Kind, Source, send};
use crate::busy::{guarded, is_busy};
use crate::client;
use crate::event::Level;
use crate::scope::Place;

/// Makes the layer with the default levels.
///
/// An `error!` becomes an event. A `warn!` and an `info!` become breadcrumbs. You can change both levels. The fields of
/// the event and of its spans go into the contexts `fields` and `spans`.
///
/// ```
/// use tracing_subscriber::layer::SubscriberExt as _;
///
/// let subscriber = tracing_subscriber::registry()
///     .with(tracing_subscriber::fmt::layer())
///     .with(mothtrap::integrations::tracing::layer());
/// tracing::subscriber::with_default(subscriber, || {
///     let failure = std::io::Error::other("no connection");
///     let error: &(dyn std::error::Error + 'static) = &failure;
///     tracing::error!(error, order = 42, "The payment failed");
/// });
/// ```
///
/// Only a field of the type `&(dyn Error + 'static)` gives the type and the sources of the error. A field such as
/// `%error` is a text.
///
/// A filter of the whole subscriber also filters what the SDK gets. To filter only one layer, use `with_filter`.
pub fn layer() -> TracingLayer {
    TracingLayer {
        event_level: LevelFilter::ERROR,
        breadcrumb_level: LevelFilter::INFO,
    }
}

/// The layer that [`layer`] makes.
#[derive(Clone, Copy, Debug)]
#[must_use = "add the layer to your subscriber"]
pub struct TracingLayer {
    event_level: LevelFilter,
    breadcrumb_level: LevelFilter,
}

impl Default for TracingLayer {
    fn default() -> Self {
        layer()
    }
}

impl TracingLayer {
    /// The lowest level that becomes an event. `LevelFilter::OFF` makes no event.
    pub fn event_level(mut self, level: impl Into<LevelFilter>) -> Self {
        self.event_level = level.into();
        self
    }

    /// The lowest level that becomes a breadcrumb. `LevelFilter::OFF` makes no breadcrumb.
    pub fn breadcrumb_level(mut self, level: impl Into<LevelFilter>) -> Self {
        self.breadcrumb_level = level.into();
        self
    }
}

/// The fields of one span.
struct SpanFields(Map<String, Value>);

impl<S> Layer<S> for TracingLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, context: Context<'_, S>) {
        if is_busy() || client::current().is_none_or(|client| !client.is_enabled()) {
            return;
        }
        let Some(span) = context.span(id) else {
            return;
        };
        let fields = guarded(|| {
            let mut fields = Call::new("tracing", Kind::Breadcrumb);
            attributes.record(&mut fields);
            fields.into_map()
        });
        span.extensions_mut().replace(SpanFields(fields.unwrap_or_default()));
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, context: Context<'_, S>) {
        if is_busy() {
            return;
        }
        let Some(span) = context.span(id) else {
            return;
        };
        let new = guarded(|| {
            let mut fields = Call::new("tracing", Kind::Breadcrumb);
            values.record(&mut fields);
            fields.into_map()
        });
        if let Some(SpanFields(fields)) = span.extensions_mut().get_mut() {
            fields.extend(new.unwrap_or_default());
        }
    }

    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        let metadata = event.metadata();
        let level = *metadata.level();
        let kind = if level <= self.event_level {
            Kind::Event
        } else if level <= self.breadcrumb_level {
            Kind::Breadcrumb
        } else {
            return;
        };
        if is_busy() {
            return;
        }
        let Some(client) = client::current().filter(|client| client.is_enabled()) else {
            return;
        };
        client.add_integration("tracing");
        let fields = guarded(|| {
            let mut fields = Call::new("tracing", kind);
            event.record(&mut fields);
            fields
        });
        let Some(mut fields) = fields else {
            return;
        };
        // The bridge from the `log` crate puts the source of the call into these fields.
        let mut of_log = |name: &str| fields.take(name);
        let target = of_log("log.target").and_then(|target| target.as_str().map(str::to_owned));
        let (file, line) = (of_log("log.file"), of_log("log.line"));
        of_log("log.module_path");
        let of_log = file
            .as_ref()
            .and_then(Value::as_str)
            .zip(line.as_ref().and_then(Value::as_u64));
        let own = || metadata.file().map(|file| file.to_owned().into()).zip(metadata.line());
        let place = of_log
            .map(|(file, line)| (file.to_owned().into(), line as u32))
            .or_else(own)
            .map(|(file, line)| Place {
                file,
                line,
                column: None,
            });
        let target = target.as_deref().unwrap_or_else(|| metadata.target());
        if client.ignores_logger(target) {
            return;
        }
        let spans = if kind == Kind::Event {
            spans(event, &context)
        } else {
            Map::new()
        };
        let level = match level {
            tracing_core::Level::ERROR => Level::Error,
            tracing_core::Level::WARN => Level::Warning,
            tracing_core::Level::INFO => Level::Info,
            _ => Level::Debug,
        };
        let source = Source {
            level,
            target,
            place,
            spans,
        };
        send(&client, fields, source);
    }
}

/// The fields of each span around the event, and `path` with the names of the spans.
fn spans<S>(event: &Event<'_>, context: &Context<'_, S>) -> Map<String, Value>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let mut spans = Map::new();
    let mut path = Vec::new();
    for span in context
        .event_scope(event)
        .into_iter()
        .flat_map(tracing_subscriber::registry::Scope::from_root)
    {
        path.push(span.name());
        if let Some(SpanFields(fields)) = span.extensions().get()
            && !fields.is_empty()
        {
            spans.insert(span.name().to_owned(), fields.clone().into());
        }
    }
    if !path.is_empty() {
        spans.entry("path").or_insert_with(|| path.join(" > ").into());
    }
    spans
}

impl Visit for Call {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        match field.name() {
            "message" => self.message(value),
            name => self.debug(name, value),
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => self.message(&format_args!("{value}")),
            name => self.text(name, value),
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.insert(field.name(), value);
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.insert(field.name(), value);
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.insert(field.name(), value);
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.insert(field.name(), value);
    }

    fn record_error(&mut self, field: &Field, value: &(dyn Error + 'static)) {
        self.error(field.name(), value);
    }
}
