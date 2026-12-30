//! The event, in the shape of the Mothtrap protocol, version 1.4.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::time;
use crate::value;

/// The maximum number of characters of each field (`PROTOCOL.md`, section 10).
pub(crate) mod limits {
    pub(crate) const MESSAGE: usize = 8192;
    pub(crate) const TRANSACTION: usize = 200;
    pub(crate) const LOGGER: usize = 64;
    pub(crate) const SERVER_NAME: usize = 256;
    pub(crate) const RELEASE: usize = 200;
    pub(crate) const DIST: usize = 64;
    pub(crate) const ENVIRONMENT: usize = 64;
    pub(crate) const TYPE: usize = 256;
    pub(crate) const MODULE: usize = 256;
    pub(crate) const FUNCTION: usize = 1024;
    pub(crate) const PATH: usize = 1024;
    pub(crate) const LINE: usize = 1024;
    pub(crate) const MECHANISM: usize = 64;
    pub(crate) const CATEGORY: usize = 64;
    pub(crate) const TAG_KEY: usize = 64;
    pub(crate) const TAG_VALUE: usize = 200;
    pub(crate) const TAGS: usize = 200;
    pub(crate) const FINGERPRINT: usize = 200;
    pub(crate) const USER_ID: usize = 128;
    pub(crate) const USER_EMAIL: usize = 256;
    pub(crate) const USERNAME: usize = 128;
    pub(crate) const USER_NAME: usize = 256;
    pub(crate) const IP_ADDRESS: usize = 45;
    pub(crate) const URL: usize = 2048;
    pub(crate) const QUERY: usize = 8192;
    pub(crate) const HEADER: usize = 1024;
    pub(crate) const EXCEPTIONS: usize = 10;
    pub(crate) const BREADCRUMBS: usize = 100;
}

/// How bad an event or a breadcrumb is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Data for a developer.
    Debug,
    /// Usual work of the app.
    Info,
    /// A problem that the app can continue after.
    Warning,
    /// An error. This is the level of a captured error.
    #[default]
    Error,
    /// An error that a person must look at now.
    Critical,
    /// An error that ends the process. This is the level of a panic that ends the process.
    Fatal,
}

impl Level {
    /// The name in the protocol, for example `warning`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Critical => "critical",
            Self::Fatal => "fatal",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The id of an event: a UUID in lowercase. Search for it in Mothtrap.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct EventId(uuid::Uuid);

impl EventId {
    pub(crate) fn new() -> Self {
        Self(uuid::Uuid::new_v4())
    }
}

impl fmt::Display for EventId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.as_hyphenated().fmt(f)
    }
}

impl fmt::Debug for EventId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EventId({self})")
    }
}

/// One event: an error, a panic or a message.
///
/// `before_send` gets the event after the scrubber ran, and can change it. An app can also
/// build an event and give it to [`capture_event`](crate::capture_event).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Event {
    /// The time of the event as RFC 3339 text.
    #[serde(default = "time::now")]
    pub timestamp: String,
    /// The level.
    #[serde(default)]
    pub level: Level,
    /// The language: `rust`.
    #[serde(default = "platform")]
    pub platform: String,
    /// The name of the logger, or the target of the log call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logger: Option<String>,
    /// The operation of the app, for example `POST /orders/{id}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction: Option<String>,
    /// The name of the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    /// The release of the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    /// The build of the release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dist: Option<String>,
    /// The environment, for example `production`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// The message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
    /// The error and its sources. The error comes first, and the root cause comes last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<Exception>,
    /// The stack of an event that has no exception.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stacktrace: Option<Stacktrace>,
    /// The steps before the event, the oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub breadcrumbs: Vec<Breadcrumb>,
    /// The person who has the error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<User>,
    /// The HTTP request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Request>,
    /// Groups of data with a name. Each value is an object.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub contexts: Map<String, Value>,
    /// The ids of the distributed trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<Trace>,
    /// Short texts for the search.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, String>,
    /// More data of the app.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub extra: Map<String, Value>,
    /// The group of the event. Empty: the server makes the group.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fingerprint: Vec<String>,
}

fn platform() -> String {
    "rust".to_owned()
}

impl Event {
    /// An empty event with the time now. Give it a message or an exception.
    pub fn new(level: Level) -> Self {
        Self {
            timestamp: time::now(),
            level,
            platform: platform(),
            logger: None,
            transaction: None,
            server_name: None,
            release: None,
            dist: None,
            environment: None,
            message: None,
            exceptions: Vec::new(),
            stacktrace: None,
            breadcrumbs: Vec::new(),
            user: None,
            request: None,
            contexts: Map::new(),
            trace: None,
            tags: BTreeMap::new(),
            extra: Map::new(),
            fingerprint: Vec::new(),
        }
    }

    /// An event with a message.
    pub fn with_message(text: impl Into<String>, level: Level) -> Self {
        Self {
            message: Some(Message::new(text)),
            ..Self::new(level)
        }
    }

    /// The frames of the event: of the exceptions and of `stacktrace`.
    pub(crate) fn frames_mut(&mut self) -> impl Iterator<Item = &mut Frame> {
        let stack = self.stacktrace.iter_mut().flat_map(|stack| &mut stack.frames);
        self.exceptions
            .iter_mut()
            .flat_map(|item| &mut item.frames)
            .chain(stack)
    }
}

/// The message of an event.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Message {
    /// The text with the values.
    pub formatted: String,
    /// The text with the placeholders, for example `Order {order} failed`. The server groups by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    /// The values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Value>,
}

impl Message {
    /// A message with no template.
    pub fn new(formatted: impl Into<String>) -> Self {
        Self {
            formatted: formatted.into(),
            template: None,
            params: Vec::new(),
        }
    }
}

/// One error of the chain.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Exception {
    /// The type, for example `OrderError::NotFound`.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The text of the error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The module of the type, for example `shop::orders`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// How the SDK got the error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mechanism: Option<Mechanism>,
    /// The frames, the newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frames: Vec<Frame>,
}

impl Exception {
    /// An exception with a type and a message.
    pub fn new(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: Some(kind.into()),
            message: Some(message.into()),
            ..Self::default()
        }
    }
}

/// How the SDK got an error.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Mechanism {
    /// The source, for example `generic`, `panic` or `tracing`.
    #[serde(rename = "type")]
    pub kind: String,
    /// False when no code of the app handled the error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handled: Option<bool>,
    /// More data.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub data: Map<String, Value>,
    /// The function that gave this error: `source`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The place of the error in the chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception_id: Option<u32>,
    /// The `exception_id` of the error that has this source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u32>,
}

impl Mechanism {
    /// A mechanism with its type.
    pub fn new(kind: impl Into<String>, handled: bool) -> Self {
        Self {
            kind: kind.into(),
            handled: Some(handled),
            ..Self::default()
        }
    }
}

/// The frames of an event that has no exception.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Stacktrace {
    /// The frames, the newest first.
    pub frames: Vec<Frame>,
}

/// One frame of a stack.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Frame {
    /// The name of the function in its module, for example `Cart::total`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// The module, for example `shop::cart`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// The source file. A file of the app is relative to the root of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The full path of the source file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abs_path: Option<String>,
    /// The line, from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The column, from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    /// True for a frame of the app. The SDK sends it only for the options `in_app_include` and
    /// `in_app_exclude`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_app: Option<bool>,
    /// The source lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<SourceContext>,
    /// Local variables. The SDK cannot read them, so only the app sets them.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub vars: Map<String, Value>,
}

/// The source lines around the line of a frame.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SourceContext {
    /// The lines before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pre: Vec<String>,
    /// The line of the frame.
    pub line: String,
    /// The lines after.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post: Vec<String>,
}

/// The type of a breadcrumb.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum BreadcrumbType {
    /// Another step.
    #[default]
    Default,
    /// An HTTP request that the app sent. `data` can have `url`, `method` and `status_code`.
    Http,
    /// A change of the page.
    Navigation,
    /// A query of a database.
    Query,
    /// An error that the app handled.
    Error,
    /// An action of the user.
    User,
    /// Data for a developer.
    Debug,
}

/// One step before an event.
///
/// ```
/// use mothtrap::{Breadcrumb, Level};
///
/// mothtrap::add_breadcrumb(
///     Breadcrumb::new("The payment started").category("payment").level(Level::Info).data("order", 42),
/// );
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Breadcrumb {
    /// The time as RFC 3339 text.
    #[serde(default = "time::now")]
    pub timestamp: String,
    /// The type.
    #[serde(rename = "type", default)]
    pub kind: BreadcrumbType,
    /// The part of the app, for example `payment`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// The text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The level.
    #[serde(default = "info")]
    pub level: Level,
    /// More data.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub data: Map<String, Value>,
}

fn info() -> Level {
    Level::Info
}

impl Breadcrumb {
    /// A breadcrumb with a text and the time now.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            timestamp: time::now(),
            kind: BreadcrumbType::Default,
            category: None,
            message: Some(message.into()),
            level: Level::Info,
            data: Map::new(),
        }
    }

    /// Sets the part of the app, for example `payment`.
    #[must_use]
    pub fn category(mut self, category: impl Into<String>) -> Self {
        self.category = Some(category.into());
        self
    }

    /// Sets the type.
    #[must_use]
    pub fn kind(mut self, kind: BreadcrumbType) -> Self {
        self.kind = kind;
        self
    }

    /// Sets the level. The default is `Info`.
    #[must_use]
    pub fn level(mut self, level: Level) -> Self {
        self.level = level;
        self
    }

    /// Adds one value.
    #[must_use]
    pub fn data(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        self.data
            .insert(key.into(), value::serialize(&value, value::SHORT_DEPTH));
        self
    }
}

/// The person who has the error. Each field that you set goes out.
///
/// ```
/// use mothtrap::User;
///
/// mothtrap::set_user(User::new(42).email("ana@example.com").field("plan", "pro"));
/// mothtrap::set_user(None);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct User {
    /// The id in the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The email address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// The login name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// The name of the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The network address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,
    /// More fields of the app.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub data: Map<String, Value>,
}

impl User {
    /// A user with an id: a number, a UUID or a text.
    pub fn new(id: impl fmt::Display) -> Self {
        Self {
            id: value::display(&id, limits::USER_ID),
            ..Self::default()
        }
    }

    /// Sets the email address.
    #[must_use]
    pub fn email(mut self, email: impl Into<String>) -> Self {
        self.email = Some(email.into());
        self
    }

    /// Sets the login name.
    #[must_use]
    pub fn username(mut self, username: impl Into<String>) -> Self {
        self.username = Some(username.into());
        self
    }

    /// Sets the name of the person.
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Sets the network address.
    #[must_use]
    pub fn ip_address(mut self, address: impl Into<String>) -> Self {
        self.ip_address = Some(address.into());
        self
    }

    /// Adds another field, for example the plan of the customer.
    #[must_use]
    pub fn field(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        self.data
            .insert(key.into(), value::serialize(&value, value::SHORT_DEPTH));
        self
    }

    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Why an event has no request body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum BodyOmitted {
    /// The option `request_body` is off.
    Policy,
    /// The body is larger than the limit.
    TooLarge,
    /// The body is not JSON and not a form.
    Binary,
    /// The app did not read all the body.
    NotRead,
}

/// The HTTP request of an event.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Request {
    /// The method, for example `POST`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// The URL with no query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The query as a text, or an object with a text or a list for each name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<Value>,
    /// The headers.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// The cookies. The SDK never sets them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cookies: BTreeMap<String, String>,
    /// The body: an object, a list or a text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
    /// Why there is no body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_omitted: Option<BodyOmitted>,
    /// Variables of the server.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

/// The ids of a distributed trace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Trace {
    /// The id of the trace: 32 hexadecimal characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    /// The id of the span: 16 hexadecimal characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_id: Option<String>,
    /// The id of the span before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<String>,
}
