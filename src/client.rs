//! Captures the events of the app and gives them to the worker.

use std::borrow::Cow;
use std::error::Error;
use std::io;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Instant;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::busy::{guarded, is_busy};
use crate::error::{Chain, Described, chain};
use crate::event::{Breadcrumb, Event, EventId, Exception, Level, Mechanism, Message, limits};
use crate::logger::Logger;
use crate::options::Options;
use crate::render::Renderer;
use crate::rules::Rules;
use crate::scope::{Place, Scope};
use crate::scrub::{FILTERED, Scrubber};
use crate::stack::Stack;
use crate::transport::{Http, Integrations, Job, Output, Sender, State, Wait, Worker};
use crate::value::{self, MARGIN, SHORT_DEPTH};
use crate::{lock, random, url};

/// The bytes that the queue counts for the addresses of a stack.
const STACK_SIZE: usize = 4096;

static CLIENT: RwLock<Option<Arc<Client>>> = RwLock::new(None);

/// The client of the last `init`.
pub(crate) fn current() -> Option<Arc<Client>> {
    CLIENT.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Makes a client the global one.
pub(crate) fn replace(client: Option<Arc<Client>>) {
    *CLIENT.write().unwrap_or_else(PoisonError::into_inner) = client;
}

/// Removes a client that is closed. A newer client stays.
pub(crate) fn remove(client: &Arc<Client>) {
    let mut current = CLIENT.write().unwrap_or_else(PoisonError::into_inner);
    if current.as_ref().is_some_and(|current| Arc::ptr_eq(current, client)) {
        *current = None;
    }
}

/// What the caller of a capture knows about it.
pub(crate) struct Capture<'a> {
    pub(crate) scope: &'a Scope,
    pub(crate) level: Level,
    pub(crate) mechanism: Mechanism,
    /// The place in the code of the app.
    pub(crate) place: Option<Place>,
    /// The target of a log call.
    pub(crate) logger: Option<&'a str>,
    /// The text of a log call that also has an error.
    pub(crate) message: Option<Message>,
    /// More contexts, for example the fields of the spans.
    pub(crate) contexts: Map<String, Value>,
    /// The stack that the error brings.
    pub(crate) stack: Option<Stack>,
}

impl<'a> Capture<'a> {
    pub(crate) fn new(scope: &'a Scope, level: Level, mechanism: Mechanism, place: impl Into<Option<Place>>) -> Self {
        Self {
            scope,
            level,
            mechanism,
            place: place.into(),
            logger: None,
            message: None,
            contexts: Map::new(),
            stack: None,
        }
    }

    /// The event with the data of the caller, and with no error.
    fn event(&mut self) -> Event {
        let mut event = Event::new(self.level);
        event.logger = self.logger.map(str::to_owned);
        event.message = self.message.take();
        event.contexts = std::mem::take(&mut self.contexts);
        event
    }
}

/// An error and its source.
pub(crate) type Found<'a> = (Described, Option<&'a (dyn Error + 'static)>);

/// Captures events and sends them from its own thread.
#[derive(Debug)]
pub(crate) struct Client {
    options: Options,
    rules: Rules,
    logger: Logger,
    state: Arc<State>,
    /// `None` when the SDK sends nothing.
    worker: Option<Worker>,
    /// Why the SDK has no worker, for the debug log.
    off_cause: &'static str,
    /// It hides the parameters of a message template.
    scrubber: Option<Scrubber>,
    integrations: Integrations,
    last_event_id: Mutex<Option<EventId>>,
}

impl Client {
    /// `options` has the values of the environment.
    pub(crate) fn new(options: Options) -> Self {
        let logger = Logger::new(options.logger.clone(), options.is_debug(), options.key.as_deref());
        let state = Arc::new(State::default());
        let integrations = Integrations::default();
        let (output, off_cause) = match Self::output(&options, &logger, &state, &integrations) {
            Ok(output) => (Some(output), ""),
            Err(cause) => (None, cause),
        };
        let worker = output.map(|output| {
            Worker::new(
                Renderer::new(&options, logger.clone()),
                output,
                Arc::clone(&state),
                logger.clone(),
                options.max_queue_size,
                options.max_queue_bytes,
            )
        });
        Self {
            rules: Rules::new(&options),
            scrubber: options
                .scrub
                .then(|| Scrubber::new(&options.scrub_fields, &options.scrub_allow)),
            options,
            logger,
            state,
            worker,
            off_cause,
            integrations,
            last_event_id: Mutex::default(),
        }
    }

    /// Where the events go, or why they go nowhere.
    fn output(
        options: &Options,
        logger: &Logger,
        state: &Arc<State>,
        integrations: &Integrations,
    ) -> Result<Output, &'static str> {
        if !options.is_enabled() {
            return Err("that the option enabled is false");
        }
        if let Some(transport) = &options.transport {
            return Ok(Output::Custom(Arc::clone(transport)));
        }
        let (Some(url), Some(key)) = (options.url.as_deref(), options.key.as_deref()) else {
            logger.problem("The SDK has no URL or no key, so it sends nothing. Set MOTHTRAP_URL and MOTHTRAP_KEY.");
            return Err("that MOTHTRAP_URL or MOTHTRAP_KEY has no value");
        };
        let invalid = "that the URL or the key is not valid";
        if let Some(problem) = url::problem(url) {
            logger.problem(&format!("{problem} The SDK is off."));
            return Err(invalid);
        }
        if !url::is_key_safe(key) {
            logger.problem(
                "The key has a space, a control character or a non-ASCII character. Copy the server key again and set \
                 MOTHTRAP_KEY. The SDK is off.",
            );
            return Err(invalid);
        }
        if let Some(warning) = url::key_problem(key) {
            logger.problem(warning);
        }
        let http = guarded(|| Http::new(url, key, options.timeout, options.compress));
        let Some(http) = http else {
            logger.problem("The SDK cannot make its HTTP client. The SDK is off.");
            return Err("that the SDK has no HTTP client");
        };
        Ok(Output::Server(Sender::new(
            http,
            url,
            options,
            Arc::clone(state),
            logger.clone(),
            Arc::clone(integrations),
        )))
    }

    pub(crate) fn options(&self) -> &Options {
        &self.options
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.worker.is_some()
    }

    /// Names an active integration in `sdk.integrations`.
    pub(crate) fn add_integration(&self, name: &'static str) {
        let mut names = lock(&self.integrations);
        if !names.contains(&name) {
            names.push(name);
        }
    }

    pub(crate) fn last_event_id(&self) -> Option<EventId> {
        *lock(&self.last_event_id)
    }

    /// True when the app ignores the logger, so its records give no breadcrumb.
    #[cfg(any(feature = "log", feature = "tracing"))]
    pub(crate) fn ignores_logger(&self, name: &str) -> bool {
        self.rules.ignores_logger(name)
    }

    /// Captures an error. `find` reads the error, and it runs only when the SDK is on.
    pub(crate) fn capture_error<'e>(&self, find: impl FnOnce() -> Found<'e>, capture: Capture<'_>) -> Option<EventId> {
        self.capture(|worker| {
            let (error, source) = find();
            let chain = chain(error, source, &capture.mechanism);
            self.send_chain(worker, chain, capture)
        })
    }

    /// Captures an error that the caller already read, for example a field of a log call.
    #[cfg(any(feature = "log", feature = "tracing"))]
    pub(crate) fn capture_chain(&self, chain: Chain, capture: Capture<'_>) -> Option<EventId> {
        self.capture(|worker| self.send_chain(worker, chain, capture))
    }

    fn send_chain(&self, worker: &Worker, chain: Chain, mut capture: Capture<'_>) -> Option<EventId> {
        let error = chain.exceptions.first()?;
        let own = capture.message.as_ref().map(|message| message.formatted.as_str());
        let texts = [error.message.as_deref(), own];
        let cause = self
            .error_rule(error)
            .or_else(|| self.refusal(capture.scope, capture.level, &texts, capture.logger, None));
        if let Some(cause) = cause {
            self.logger.lost(1, cause);
            return None;
        }
        if let Some(place) = &capture.place {
            let now = Instant::now();
            if capture.scope.is_repeat(&chain.identities, place, now) {
                self.logger.lost(1, "that the SDK captured this error at another line");
                return None;
            }
            if let Some(identity) = chain.own {
                capture.scope.note_capture(identity, place.clone(), now);
            }
        }
        if !self.is_open(worker) {
            return None;
        }
        let mut event = capture.event();
        event.exceptions = chain.exceptions;
        let stack = capture
            .stack
            .take()
            .unwrap_or_else(|| Stack::capture(capture.place.take()));
        self.submit(worker, capture.scope, event, Some(stack))
    }

    fn error_rule(&self, error: &Exception) -> Option<&'static str> {
        let is_ignored = self
            .rules
            .ignores_error(error.kind.as_deref()?, error.module.as_deref());
        is_ignored.then_some("the option ignore_errors")
    }

    /// Captures a message, for example of a log call.
    pub(crate) fn capture_message(&self, mut capture: Capture<'_>) -> Option<EventId> {
        self.capture(|worker| {
            let message = capture.message.as_ref();
            let texts = [
                message.map(|message| message.formatted.as_str()),
                message.and_then(|message| message.template.as_deref()),
            ];
            if let Some(cause) = self.refusal(capture.scope, capture.level, &texts, capture.logger, None) {
                self.logger.lost(1, cause);
                return None;
            }
            if !self.is_open(worker) {
                return None;
            }
            let event = capture.event();
            let place = capture.place.take();
            let stack = if self.options.attach_stacktrace {
                Some(Stack::capture(place))
            } else {
                // One frame tells the place of a log call.
                place.filter(|_| capture.logger.is_some()).map(Stack::of_place)
            };
            self.submit(worker, capture.scope, event, stack)
        })
    }

    /// Captures a panic. The panic hook calls it, so it runs no code of the app.
    pub(crate) fn capture_panic(&self, text: &str, mut capture: Capture<'_>) -> Option<EventId> {
        self.capture(|worker| {
            let texts = [Some(text), None];
            if let Some(cause) = self.refusal(capture.scope, capture.level, &texts, None, None) {
                self.logger.lost(1, cause);
                return None;
            }
            if !self.is_open(worker) {
                return None;
            }
            let mut event = capture.event();
            let message = value::bounded(text, limits::MESSAGE);
            let mut exception = Exception::new("panic", message);
            exception.mechanism = Some(std::mem::take(&mut capture.mechanism));
            event.exceptions.push(exception);
            let stack = Stack::capture(capture.place.take());
            self.submit(worker, capture.scope, event, Some(stack))
        })
    }

    /// Captures an event that the app made.
    pub(crate) fn capture_event(&self, event: Event, scope: &Scope) -> Option<EventId> {
        self.capture(|worker| {
            let message = event.message.as_ref().map(|message| message.formatted.as_str());
            let error = event.exceptions.first();
            let rule = error.and_then(|error| self.error_rule(error));
            let texts = [message, error.and_then(|error| error.message.as_deref())];
            let (logger, transaction) = (event.logger.as_deref(), event.transaction.as_deref());
            if let Some(cause) = rule.or_else(|| self.refusal(scope, event.level, &texts, logger, transaction)) {
                self.logger.lost(1, cause);
                return None;
            }
            if !self.is_open(worker) {
                return None;
            }
            self.submit(worker, scope, event, None)
        })
    }

    /// Runs a capture when the SDK is on. A capture inside another one does nothing.
    fn capture(&self, work: impl FnOnce(&Worker) -> Option<EventId>) -> Option<EventId> {
        if is_busy() {
            return None;
        }
        guarded(|| {
            let Some(worker) = &self.worker else {
                self.logger.lost(1, self.off_cause);
                return None;
            };
            work(worker)
        })
        .flatten()
    }

    /// The rule of the app that ignores the event.
    fn refusal(
        &self,
        scope: &Scope,
        level: Level,
        texts: &[Option<&str>],
        logger: Option<&str>,
        transaction: Option<&str>,
    ) -> Option<&'static str> {
        let rules = &self.rules;
        if rules.is_too_low(scope.level().unwrap_or(level)) {
            return Some("the option min_level");
        }
        if texts.iter().flatten().any(|text| rules.ignores_message(text)) {
            return Some("the option ignore_messages");
        }
        if logger.is_some_and(|logger| rules.ignores_logger(logger)) {
            return Some("the option ignore_loggers");
        }
        let transaction = transaction
            .map(Cow::Borrowed)
            .or_else(|| scope.transaction().map(Cow::Owned));
        transaction
            .is_some_and(|name| rules.ignores_transaction(&name))
            .then_some("the option ignore_transactions")
    }

    /// The checks that come before the slow work: the sample rate, a pause, a rate limit and a full queue.
    fn is_open(&self, worker: &Worker) -> bool {
        let rate = self.options.sample_rate;
        if rate < 1.0 && random() >= rate {
            self.logger.lost(1, "the option sample_rate");
            return false;
        }
        if let Some(cause) = self.state.refusal() {
            worker.count_unsent();
            self.logger.lost(1, &cause);
            return false;
        }
        if worker.is_full() {
            worker.refuse();
            return false;
        }
        true
    }

    fn submit(&self, worker: &Worker, scope: &Scope, mut event: Event, stack: Option<Stack>) -> Option<EventId> {
        scope.apply(&mut event, self.options.max_breadcrumbs, self.options.send_user_ip);
        let id = EventId::new();
        let job = Job {
            id,
            size: json_size(&event) + stack.as_ref().map_or(0, |_| STACK_SIZE),
            event: Box::new(event),
            stack,
        };
        if !worker.submit(job) {
            return None;
        }
        *lock(&self.last_event_id) = Some(id);
        scope.set_last_event_id(id);
        Some(id)
    }

    /// Makes a message from a template. A parameter with a secret name gets `[Filtered]`.
    pub(crate) fn message(&self, template: &str, params: &impl Serialize) -> Message {
        let params = value::serialize(params, SHORT_DEPTH + 1);
        let is_secret = |name: &str, value: &Value| {
            let scrubber = self.scrubber.as_ref();
            scrubber.is_some_and(|scrubber| scrubber.is_secret_param(name, value))
        };
        fill_template(template, params, is_secret)
    }

    pub(crate) fn add_breadcrumb(&self, scope: &Scope, breadcrumb: Breadcrumb) {
        let maximum = self.options.max_breadcrumbs;
        if maximum == 0 || is_busy() || !self.is_enabled() {
            return;
        }
        let breadcrumb = match &self.options.before_breadcrumb {
            Some(function) => match guarded(|| function(breadcrumb)) {
                Some(breadcrumb) => breadcrumb,
                None => {
                    self.logger
                        .problem("The function before_breadcrumb panicked. The SDK dropped the breadcrumb.");
                    None
                }
            },
            None => Some(breadcrumb),
        };
        let Some(mut breadcrumb) = breadcrumb else {
            return;
        };
        if let Some(message) = &mut breadcrumb.message {
            value::shorten(message, limits::MESSAGE, MARGIN);
        }
        value::limit_object(&mut breadcrumb.data, SHORT_DEPTH + 1, MARGIN);
        scope.push_breadcrumb(breadcrumb, maximum);
    }

    /// Sends the queued events now. Returns false when the time is over.
    pub(crate) fn flush(&self, wait: Wait) -> bool {
        // The thread of the SDK cannot wait for itself, for example in `before_send`.
        !is_busy() && self.worker.as_ref().is_none_or(|worker| worker.flush(wait))
    }

    /// Sends the queued events, then stops the client.
    pub(crate) fn close(&self, wait: Wait) -> bool {
        !is_busy() && self.worker.as_ref().is_none_or(|worker| worker.close(wait))
    }

    /// The wait of the guard and of the panic hook.
    pub(crate) fn wait_at_the_end(&self) -> Wait {
        Wait::at_the_end(self.options.shutdown_timeout)
    }
}

/// Puts the parameters into the placeholders of a template, for example `{order}`.
fn fill_template(template: &str, params: Value, is_secret: impl Fn(&str, &Value) -> bool) -> Message {
    let template = value::bounded(template, limits::MESSAGE);
    let mut params = match params {
        Value::Object(params) => params,
        Value::Array(params) if !params.is_empty() => {
            return Message {
                template: Some(template.to_owned()),
                params,
                ..Message::new(template)
            };
        }
        _ => return Message::new(template),
    };
    for (name, value) in &mut params {
        if is_secret(name, value) {
            *value = FILTERED.into();
        }
    }
    let mut message = Message::default();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        message.formatted.push_str(before);
        let found = after
            .split_once('}')
            .and_then(|(name, after)| Some((params.get(name)?, after)));
        if let Some((value, after)) = found {
            match value {
                Value::String(text) => message.formatted.push_str(text),
                other => message.formatted.push_str(&other.to_string()),
            }
            message.params.push(value.clone());
            rest = after;
        } else {
            message.formatted.push('{');
            rest = after;
        }
    }
    message.formatted.push_str(rest);
    message.template = (!message.params.is_empty()).then(|| template.to_owned());
    message
}

/// The number of the bytes of an event as JSON. It makes no text.
fn json_size(event: &Event) -> usize {
    struct Counter(usize);
    impl io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    // The counter has no error.
    let _ = serde_json::to_writer(&mut counter, event);
    counter.0
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::error::describe;
    use crate::{MemoryTransport, User};

    const LONG: Duration = Duration::from_secs(60);

    fn client(options: Options) -> (Client, MemoryTransport) {
        let transport = MemoryTransport::new();
        let options = options.transport(transport.clone()).with_env(&|_| None);
        (Client::new(options), transport)
    }

    fn place(line: u32) -> Place {
        Place {
            file: "src/a.rs".into(),
            line,
            column: None,
        }
    }

    fn capture(client: &Client, scope: &Scope, error: &(impl Error + 'static), line: u32) -> Option<EventId> {
        let capture = Capture::new(scope, Level::Error, Mechanism::new("generic", true), place(line));
        client.capture_error(|| (describe(error), error.source()), capture)
    }

    fn message(client: &Client, scope: &Scope, text: &str, level: Level) -> Option<EventId> {
        client.capture_message(Capture {
            message: Some(Message::new(text)),
            ..Capture::new(scope, level, Mechanism::default(), place(1))
        })
    }

    #[test]
    fn an_error_goes_out_with_the_scope() {
        let (client, transport) = client(Options::new());
        let scope = Scope::new();
        scope.set_user(User::new(7));
        client.add_breadcrumb(&scope, Breadcrumb::new("a"));
        let error = io::Error::other("full");
        let id = capture(&client, &scope, &error, 3).unwrap();
        assert!(client.flush(Wait::exact(LONG)));
        assert_eq!(transport.ids(), [id]);
        assert_eq!((client.last_event_id(), scope.last_event_id()), (Some(id), Some(id)));
        let event = transport.events().remove(0);
        assert_eq!(event.exceptions[0].kind.as_deref(), Some("std::io::Error"));
        assert_eq!(event.exceptions[0].message.as_deref(), Some("full"));
        assert_eq!(event.user.unwrap().id.as_deref(), Some("7"));
        assert_eq!(event.breadcrumbs.len(), 1);
    }

    #[test]
    fn an_error_that_the_app_also_logs_is_one_event() {
        let (client, transport) = client(Options::new());
        let (scope, error) = loop {
            let (scope, error, start) = (Scope::new(), io::Error::other("full"), Instant::now());
            assert!(capture(&client, &scope, &error, 3).is_some());
            let repeat = capture(&client, &scope, &error, 9);
            // The rule has a limit of 1 second, and a computer with much work can be slower.
            if start.elapsed() < Duration::from_secs(1) {
                assert_eq!(repeat, None);
                break (scope, error);
            }
            assert!(client.flush(Wait::exact(LONG)));
            transport.clear();
        };
        assert!(capture(&client, &scope, &error, 3).is_some(), "a loop");
        assert!(capture(&client, &Scope::new(), &error, 9).is_some(), "another request");
        assert!(client.flush(Wait::exact(LONG)));
        assert_eq!(transport.events().len(), 3);
    }

    #[test]
    fn the_rules_of_the_app_ignore_events() {
        let scope = Scope::new();
        let sent = |options: Options, text: &str, level| {
            let client = client(options).0;
            message(&client, &scope, text, level).is_some()
        };
        assert!(sent(Options::new(), "a", Level::Debug));
        assert!(!sent(Options::new().min_level(Level::Error), "a", Level::Warning));
        assert!(!sent(
            Options::new().ignore_messages(["reset"]),
            "connection reset",
            Level::Error
        ));
        assert!(!sent(Options::new().sample_rate(0.0), "a", Level::Error));
        assert!(!sent(Options::new().enabled(false), "a", Level::Error));
        let (client, _) = client(
            Options::new()
                .ignore_errors(["std::io::Error"])
                .ignore_transactions(["GET /*"]),
        );
        assert!(capture(&client, &scope, &io::Error::other("a"), 1).is_none());
        assert!(message(&client, &scope, "a", Level::Error).is_some());
        scope.set_transaction("GET /health");
        assert!(message(&client, &scope, "a", Level::Error).is_none());
    }

    #[test]
    fn before_breadcrumb_changes_and_drops_and_can_panic() {
        let (client, _) = client(Options::new().max_breadcrumbs(2).before_breadcrumb(|mut breadcrumb| {
            match breadcrumb.message.as_deref() {
                Some("drop") => None,
                Some("panic") => panic!("a test panic"),
                _ => {
                    breadcrumb.category = Some("changed".into());
                    Some(breadcrumb)
                }
            }
        }));
        let scope = Scope::new();
        for text in ["a", "drop", "panic", "b", "c"] {
            client.add_breadcrumb(&scope, Breadcrumb::new(text));
        }
        let mut event = Event::new(Level::Error);
        scope.apply(&mut event, 50, true);
        let texts: Vec<_> = event
            .breadcrumbs
            .iter()
            .filter_map(|item| item.message.as_deref())
            .collect();
        assert_eq!(texts, ["b", "c"]);
        assert_eq!(event.breadcrumbs[0].category.as_deref(), Some("changed"));
    }

    #[test]
    fn a_template_keeps_its_parameters() {
        let fill = |template: &str, params: Value| {
            let message = fill_template(template, params, |name, _| name == "token");
            (message.formatted, message.template, message.params)
        };
        let template = "Order {order} of {name} failed {times} {missing} {";
        assert_eq!(
            fill(template, json!({"order": 7, "name": "Ana", "times": null, "unused": 1})),
            (
                "Order 7 of Ana failed null {missing} {".to_owned(),
                Some(template.to_owned()),
                vec![json!(7), json!("Ana"), json!(null)]
            )
        );
        assert_eq!(fill("{token}", json!({"token": "x"})).0, FILTERED);
        assert_eq!(fill("a", json!({"b": 1})), ("a".to_owned(), None, vec![]));
        assert_eq!(fill("a", json!(null)), ("a".to_owned(), None, vec![]));
        assert_eq!(
            fill("a", json!([1])),
            ("a".to_owned(), Some("a".to_owned()), vec![json!(1)])
        );
        // A value cannot add a placeholder.
        assert_eq!(fill("{a}{b}", json!({"a": "{b}", "b": 1})).0, "{b}1");
    }

    #[test]
    fn a_wrong_url_or_key_turns_the_client_off() {
        for (url, key, text) in [
            ("", "", "The SDK has no URL or no key"),
            ("https://errors.example.com", "", "The SDK has no URL or no key"),
            ("http://errors.example.com", "mts_0", "The URL must start with https://"),
            (
                "https://errors.example.com",
                "mts_secret\u{1}key",
                "The key has a space",
            ),
        ] {
            let lines: Arc<Mutex<Vec<String>>> = Arc::default();
            let seen = Arc::clone(&lines);
            let options = Options::new()
                .url(url)
                .key(key)
                .logger(move |line| lock(&seen).push(line.to_owned()));
            let client = Client::new(options.with_env(&|_| None));
            assert!(!client.is_enabled());
            assert!(message(&client, &Scope::new(), "a", Level::Error).is_none());
            assert!(client.flush(Wait::exact(LONG)) && client.close(Wait::exact(LONG)));
            let lines = lock(&lines);
            assert!(
                lines.len() == 1 && lines[0].contains(text) && !lines[0].contains("secret"),
                "{lines:?}"
            );
        }
    }

    /// The panic hook uses this wait with `panic = "abort"`.
    #[test]
    fn a_flush_at_the_end_waits_more_while_the_sdk_prepares_the_event() {
        let slow = |event| {
            std::thread::sleep(Duration::from_millis(1500));
            Some(event)
        };
        let options = Options::new().shutdown_timeout(Duration::from_millis(500));
        let (client, transport) = client(options.before_send(slow));
        assert!(message(&client, &Scope::new(), "a", Level::Error).is_some());
        assert!(!client.flush(Wait::exact(Duration::from_millis(500))));
        assert!(client.flush(client.wait_at_the_end()));
        assert_eq!(transport.events().len(), 1);
    }

    #[test]
    fn a_closed_client_takes_no_event() {
        let (client, transport) = client(Options::new());
        let scope = Scope::new();
        assert!(message(&client, &scope, "a", Level::Error).is_some());
        assert!(client.close(Wait::exact(LONG)));
        assert!(message(&client, &scope, "b", Level::Error).is_none());
        assert_eq!(transport.events().len(), 1);
    }

    #[test]
    fn a_capture_inside_the_sdk_does_nothing() {
        let (client, _) = client(Options::new());
        let id = guarded(|| message(&client, &Scope::new(), "a", Level::Error));
        assert_eq!(id, Some(None));
        assert_eq!(guarded(|| client.flush(Wait::exact(LONG))), Some(false));
    }
}
