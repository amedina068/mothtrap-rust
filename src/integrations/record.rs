//! One log call of the app, from the `log` crate or from `tracing`.

use std::error::Error;
use std::fmt::{Debug, Write as _};

use serde_json::{Map, Value};

use crate::client::{Capture, Client};
use crate::error::{Chain, chain, describe_source, source_of};
use crate::event::{Breadcrumb, BreadcrumbType, Level, Mechanism, Message, limits};
use crate::scope::{Place, Scope};
use crate::value::{self, Bounded, FIELD_DEPTH, KEYS, STRING};

/// What the SDK makes from a log call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Event,
    Breadcrumb,
}

/// The message and the fields of a log call.
#[derive(Debug)]
pub(super) struct Call {
    /// The integration: `log` or `tracing`.
    name: &'static str,
    kind: Kind,
    message: Option<String>,
    fields: Map<String, Value>,
    /// The error of an event, with its sources.
    chain: Option<Chain>,
}

impl Call {
    pub(super) fn new(name: &'static str, kind: Kind) -> Self {
        Self {
            name,
            kind,
            message: None,
            fields: Map::new(),
            chain: None,
        }
    }

    pub(super) fn message(&mut self, message: &dyn Debug) {
        let mut text = Bounded::new(limits::MESSAGE + value::MARGIN);
        // A text that is too long stops the writer.
        let _ = write!(text, "{message:?}");
        self.message = Some(text.text);
    }

    pub(super) fn insert(&mut self, name: &str, value: impl Into<Value>) {
        if self.fields.len() < KEYS {
            self.fields.insert(name.to_owned(), value.into());
        }
    }

    pub(super) fn text(&mut self, name: &str, text: &str) {
        self.insert(name, value::bounded(text, STRING));
    }

    pub(super) fn debug(&mut self, name: &str, value: &dyn Debug) {
        let mut text = Bounded::new(STRING + value::MARGIN);
        let _ = write!(text, "{value:?}");
        self.insert(name, text.text);
    }

    /// The first error gives the exceptions of the event. In a breadcrumb, an error is a text.
    pub(super) fn error(&mut self, name: &str, error: &(dyn Error + 'static)) {
        if self.kind == Kind::Event && self.chain.is_none() {
            let mechanism = Mechanism::new(self.name, true);
            self.chain = Some(chain(describe_source(error), source_of(error), &mechanism));
        } else {
            let text = value::display(error, STRING).unwrap_or_default();
            self.insert(name, text);
        }
    }

    #[cfg(feature = "tracing")]
    pub(super) fn into_map(self) -> Map<String, Value> {
        self.fields
    }

    #[cfg(feature = "tracing")]
    pub(super) fn take(&mut self, name: &str) -> Option<Value> {
        self.fields.remove(name)
    }

    /// The fields of a call with no message, for example `code=7 step="pay"`.
    fn text_of_fields(&self) -> String {
        let pairs = self.fields.iter().map(|(name, value)| format!("{name}={value}"));
        pairs.collect::<Vec<_>>().join(" ")
    }
}

/// Where the app made the log call.
#[derive(Debug)]
pub(super) struct Source<'a> {
    pub(super) level: Level,
    /// The target of the call. It is the module of the app by default.
    pub(super) target: &'a str,
    pub(super) place: Option<Place>,
    /// The fields of the spans.
    pub(super) spans: Map<String, Value>,
}

/// Makes an event or a breadcrumb.
pub(super) fn send(client: &Client, mut fields: Call, source: Source<'_>) {
    let scope = Scope::current();
    let has_text = fields.message.as_ref().is_some_and(|message| !message.is_empty());
    if fields.kind == Kind::Breadcrumb {
        let message = if has_text {
            fields.message.take()
        } else {
            Some(fields.text_of_fields())
        };
        let kind = match source.level {
            Level::Error => BreadcrumbType::Error,
            Level::Debug => BreadcrumbType::Debug,
            _ => BreadcrumbType::Default,
        };
        let mut breadcrumb = Breadcrumb::new(message.unwrap_or_default());
        breadcrumb.kind = kind;
        breadcrumb.level = source.level;
        breadcrumb.category = Some(source.target.to_owned());
        breadcrumb.data = fields.fields;
        client.add_breadcrumb(&scope, breadcrumb);
        return;
    }
    let message = match (has_text, &fields.chain) {
        (true, _) => fields.message.take(),
        (false, Some(_)) => None,
        (false, None) if fields.fields.is_empty() => Some("The log call has no text".to_owned()),
        (false, None) => Some(fields.text_of_fields()),
    };
    let mut capture = Capture::new(&scope, source.level, Mechanism::default(), source.place);
    capture.logger = Some(source.target);
    capture.message = message.map(Message::new);
    for (name, mut group) in [("fields", fields.fields), ("spans", source.spans)] {
        if !group.is_empty() {
            value::limit_object(&mut group, FIELD_DEPTH, value::MARGIN);
            capture.contexts.insert(name.to_owned(), group.into());
        }
    }
    match fields.chain {
        Some(chain) => client.capture_chain(chain, capture),
        None => client.capture_message(capture),
    };
}
