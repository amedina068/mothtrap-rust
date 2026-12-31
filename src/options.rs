//! The options of the SDK and their environment variables.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::event::{Breadcrumb, Event, Level};
use crate::git;
use crate::logger::Writer;
use crate::transport::Transport;

/// The headers that the SDK sends by default, in lowercase.
const HEADERS: [&str; 9] = [
    "accept",
    "accept-language",
    "content-type",
    "content-length",
    "host",
    "origin",
    "referer",
    "user-agent",
    "x-request-id",
];
/// The maximum time of one request.
const MAX_TIMEOUT: Duration = Duration::from_secs(10);
const MIN_OUTAGE_PAUSE: Duration = Duration::from_secs(1);

type BeforeSend = Arc<dyn Fn(Event) -> Option<Event> + Send + Sync>;
type BeforeBreadcrumb = Arc<dyn Fn(Breadcrumb) -> Option<Breadcrumb> + Send + Sync>;

/// Which request bodies the SDK sends. It sends only JSON and forms, and never a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RequestBody {
    /// No body.
    #[default]
    Never,
    /// A body of 10 KiB or less.
    Small,
    /// A body of 64 KiB or less.
    Always,
}

/// The options of [`init`](crate::init).
///
/// Each option has a default value, so `Options::new()` is enough when `MOTHTRAP_URL` and `MOTHTRAP_KEY` are
/// set.
///
/// ```
/// use std::time::Duration;
/// use mothtrap::Options;
///
/// let options = Options::new()
///     .environment("production")
///     .release(mothtrap::release!())
///     .tag("region", "mx")
///     .shutdown_timeout(Duration::from_secs(5));
/// ```
#[derive(Clone)]
#[must_use = "give the options to `mothtrap::init`"]
#[expect(clippy::struct_excessive_bools, reason = "each option is one switch of the app")]
pub struct Options {
    pub(crate) url: Option<String>,
    pub(crate) key: Option<String>,
    pub(crate) enabled: Option<bool>,
    pub(crate) environment: Option<String>,
    pub(crate) release: Option<String>,
    pub(crate) dist: Option<String>,
    pub(crate) server_name: Option<String>,
    pub(crate) tags: BTreeMap<String, String>,
    pub(crate) debug: Option<bool>,
    pub(crate) min_level: Option<Level>,
    pub(crate) ignore_errors: Vec<String>,
    pub(crate) ignore_messages: Vec<String>,
    pub(crate) ignore_transactions: Vec<String>,
    pub(crate) ignore_loggers: Vec<String>,
    pub(crate) sample_rate: f64,
    pub(crate) before_send: Option<BeforeSend>,
    pub(crate) before_breadcrumb: Option<BeforeBreadcrumb>,
    pub(crate) max_breadcrumbs: usize,
    pub(crate) send_user_ip: bool,
    pub(crate) request_body: RequestBody,
    pub(crate) request_headers: Vec<String>,
    pub(crate) scrub: bool,
    pub(crate) scrub_fields: Vec<String>,
    pub(crate) scrub_allow: Vec<String>,
    pub(crate) attach_stacktrace: bool,
    pub(crate) context_lines: usize,
    pub(crate) in_app_include: Vec<String>,
    pub(crate) in_app_exclude: Vec<String>,
    pub(crate) project_root: Option<PathBuf>,
    pub(crate) panic_hook: bool,
    pub(crate) shutdown_timeout: Duration,
    pub(crate) timeout: Duration,
    pub(crate) max_retries: u32,
    pub(crate) max_retry_wait: Duration,
    pub(crate) outage_pause: Duration,
    pub(crate) max_queue_size: usize,
    pub(crate) max_queue_bytes: usize,
    pub(crate) compress: bool,
    pub(crate) logger: Option<Writer>,
    pub(crate) transport: Option<Arc<dyn Transport>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            url: None,
            key: None,
            enabled: None,
            environment: None,
            release: None,
            dist: None,
            server_name: None,
            tags: BTreeMap::new(),
            debug: None,
            min_level: None,
            ignore_errors: Vec::new(),
            ignore_messages: Vec::new(),
            ignore_transactions: Vec::new(),
            ignore_loggers: Vec::new(),
            sample_rate: 1.0,
            before_send: None,
            before_breadcrumb: None,
            max_breadcrumbs: 50,
            send_user_ip: true,
            request_body: RequestBody::Never,
            request_headers: Vec::new(),
            scrub: true,
            scrub_fields: Vec::new(),
            scrub_allow: Vec::new(),
            attach_stacktrace: false,
            context_lines: 5,
            in_app_include: Vec::new(),
            in_app_exclude: Vec::new(),
            project_root: None,
            panic_hook: true,
            shutdown_timeout: Duration::from_secs(2),
            timeout: Duration::from_secs(5),
            max_retries: 3,
            max_retry_wait: Duration::from_secs(10),
            outage_pause: Duration::from_secs(60),
            max_queue_size: 500,
            max_queue_bytes: 10 * 1024 * 1024,
            compress: true,
            logger: None,
            transport: None,
        }
    }
}

impl fmt::Debug for Options {
    /// Never shows the key.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A function or a transport has no useful `Debug`.
        let is_set = |is_set: bool| if is_set { "set" } else { "not set" };
        f.debug_struct("Options")
            .field("url", &self.url.as_deref().map(crate::url::host))
            .field("key", &self.key.as_ref().map(|_| "[Filtered]"))
            .field("enabled", &self.enabled)
            .field("environment", &self.environment)
            .field("release", &self.release)
            .field("dist", &self.dist)
            .field("server_name", &self.server_name)
            .field("tags", &self.tags)
            .field("debug", &self.debug)
            .field("min_level", &self.min_level)
            .field("ignore_errors", &self.ignore_errors)
            .field("ignore_messages", &self.ignore_messages)
            .field("ignore_transactions", &self.ignore_transactions)
            .field("ignore_loggers", &self.ignore_loggers)
            .field("sample_rate", &self.sample_rate)
            .field("before_send", &is_set(self.before_send.is_some()))
            .field("before_breadcrumb", &is_set(self.before_breadcrumb.is_some()))
            .field("max_breadcrumbs", &self.max_breadcrumbs)
            .field("send_user_ip", &self.send_user_ip)
            .field("request_body", &self.request_body)
            .field("request_headers", &self.request_headers)
            .field("scrub", &self.scrub)
            .field("scrub_fields", &self.scrub_fields)
            .field("scrub_allow", &self.scrub_allow)
            .field("attach_stacktrace", &self.attach_stacktrace)
            .field("context_lines", &self.context_lines)
            .field("in_app_include", &self.in_app_include)
            .field("in_app_exclude", &self.in_app_exclude)
            .field("project_root", &self.project_root)
            .field("panic_hook", &self.panic_hook)
            .field("shutdown_timeout", &self.shutdown_timeout)
            .field("timeout", &self.timeout)
            .field("max_retries", &self.max_retries)
            .field("max_retry_wait", &self.max_retry_wait)
            .field("outage_pause", &self.outage_pause)
            .field("max_queue_size", &self.max_queue_size)
            .field("max_queue_bytes", &self.max_queue_bytes)
            .field("compress", &self.compress)
            .field("logger", &is_set(self.logger.is_some()))
            .field("transport", &is_set(self.transport.is_some()))
            .finish()
    }
}

fn texts(items: impl IntoIterator<Item = impl Into<String>>) -> Vec<String> {
    items
        .into_iter()
        .map(|item| Into::<String>::into(item).trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect()
}

impl Options {
    /// The default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// The base URL of the Mothtrap server, for example `https://errors.example.com`. The default is
    /// `MOTHTRAP_URL`.
    ///
    /// The URL must start with `https://`. The SDK accepts `http://` only for an internal host.
    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// The server key of the project. It starts with `mts_`. The default is `MOTHTRAP_KEY`.
    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// `false` turns off all sends. The default is `MOTHTRAP_ENABLED`, else `true`.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = Some(enabled);
        self
    }

    /// The environment of the events. The default is `MOTHTRAP_ENVIRONMENT`, else `production`.
    pub fn environment(mut self, environment: impl Into<String>) -> Self {
        self.environment = Some(environment.into());
        self
    }

    /// The release of the events. The default is `MOTHTRAP_RELEASE`, else the commit of `.git/HEAD`.
    ///
    /// Use [`release!`](crate::release!) for the name and the version of your crate.
    pub fn release(mut self, release: impl Into<String>) -> Self {
        self.release = Some(release.into());
        self
    }

    /// The build of the release.
    pub fn dist(mut self, dist: impl Into<String>) -> Self {
        self.dist = Some(dist.into());
        self
    }

    /// The server name in the events. The default is the host name.
    pub fn server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = Some(name.into());
        self
    }

    /// Adds a tag to all the events.
    pub fn tag(mut self, key: impl Into<String>, value: impl fmt::Display) -> Self {
        self.tags.insert(key.into(), value.to_string());
        self
    }

    /// Logs the cause for each event that does not go out. The default is `MOTHTRAP_DEBUG`, else `false`.
    pub fn debug(mut self, debug: bool) -> Self {
        self.debug = Some(debug);
        self
    }

    /// The lowest level that goes out.
    pub fn min_level(mut self, level: Level) -> Self {
        self.min_level = Some(level);
        self
    }

    /// The types of the errors that do not go out.
    ///
    /// Write the name of the type (`OrderError`), its full path (`shop::orders::OrderError`) or one variant
    /// (`OrderError::NotFound`).
    pub fn ignore_errors(mut self, types: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.ignore_errors = texts(types);
        self
    }

    /// Parts of the message of an event that does not go out.
    pub fn ignore_messages(mut self, parts: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.ignore_messages = parts
            .into_iter()
            .map(Into::into)
            .filter(|part: &String| !part.trim().is_empty())
            .collect();
        self
    }

    /// The transactions that send no event, for example `GET /health`. `*` matches each text.
    pub fn ignore_transactions(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.ignore_transactions = texts(names);
        self
    }

    /// The loggers, or the targets, that send no event and give no breadcrumb. Their children count too.
    /// `*` matches each text.
    pub fn ignore_loggers(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.ignore_loggers = texts(names);
        self
    }

    /// The share of the events that go out, from 0 to 1. The default is 1.
    pub fn sample_rate(mut self, rate: f64) -> Self {
        self.sample_rate = if rate.is_nan() { 1.0 } else { rate.clamp(0.0, 1.0) };
        self
    }

    /// A function that can change an event, or drop it with `None`.
    ///
    /// It runs after the scrubber, on the thread of the SDK. If it panics, the SDK drops the event.
    pub fn before_send(mut self, function: impl Fn(Event) -> Option<Event> + Send + Sync + 'static) -> Self {
        self.before_send = Some(Arc::new(function));
        self
    }

    /// A function that can change a breadcrumb, or drop it with `None`. It runs on the thread of the app.
    pub fn before_breadcrumb(
        mut self,
        function: impl Fn(Breadcrumb) -> Option<Breadcrumb> + Send + Sync + 'static,
    ) -> Self {
        self.before_breadcrumb = Some(Arc::new(function));
        self
    }

    /// The breadcrumbs that an event keeps, from 0 to 100. The default is 50.
    pub fn max_breadcrumbs(mut self, count: usize) -> Self {
        self.max_breadcrumbs = count.min(100);
        self
    }

    /// Adds the IP address of the client of a request to the user. The default is `true`.
    pub fn send_user_ip(mut self, send: bool) -> Self {
        self.send_user_ip = send;
        self
    }

    /// Which request bodies go out. The default is [`RequestBody::Never`].
    pub fn request_body(mut self, policy: RequestBody) -> Self {
        self.request_body = policy;
        self
    }

    /// More request headers to send.
    pub fn request_headers(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.request_headers = texts(names);
        self
    }

    /// Replaces secrets with `[Filtered]` before the send. The default is `true`.
    pub fn scrub(mut self, scrub: bool) -> Self {
        self.scrub = scrub;
        self
    }

    /// More key names to filter.
    pub fn scrub_fields(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.scrub_fields = texts(names);
        self
    }

    /// Exact key names that the scrubber keeps, for example `session_type`.
    pub fn scrub_allow(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.scrub_allow = texts(names);
        self
    }

    /// Adds the call stack to a message. The default is `false`.
    pub fn attach_stacktrace(mut self, attach: bool) -> Self {
        self.attach_stacktrace = attach;
        self
    }

    /// The source lines before and after the line of each frame, from 0 to 5. The default is 5.
    ///
    /// The SDK reads them only when the source file is on the disk of the server.
    pub fn context_lines(mut self, lines: usize) -> Self {
        self.context_lines = lines.min(5);
        self
    }

    /// Module or path prefixes of the frames that are in your app, for example `shop::orders`.
    ///
    /// By default, the server finds the frames of your app.
    pub fn in_app_include(mut self, prefixes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.in_app_include = texts(prefixes);
        self
    }

    /// Module or path prefixes of the frames that are not in your app. It wins over `in_app_include`.
    pub fn in_app_exclude(mut self, prefixes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.in_app_exclude = texts(prefixes);
        self
    }

    /// The folder of the project at build time. The paths of the frames are relative to it.
    ///
    /// By default, the SDK finds the folder from the paths in the program.
    pub fn project_root(mut self, folder: impl Into<PathBuf>) -> Self {
        self.project_root = Some(folder.into());
        self
    }

    /// Installs a panic hook that sends each panic and then calls the hook from before. The default is `true`.
    pub fn panic_hook(mut self, install: bool) -> Self {
        self.panic_hook = install;
        self
    }

    /// The longest time that the drop of the guard waits to send the queued events. The default is 2 seconds.
    ///
    /// The time starts when the events are ready. While the SDK prepares them, the guard waits 3 seconds more at
    /// most. With `Duration::ZERO`, the guard never waits. With `panic = "abort"`, the panic hook has the same limits.
    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    /// The time limit of one request. The default is 5 seconds, and the maximum is 10.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.clamp(Duration::from_millis(1), MAX_TIMEOUT);
        self
    }

    /// The retries of one batch. The default is 3.
    pub fn max_retries(mut self, retries: u32) -> Self {
        self.max_retries = retries;
        self
    }

    /// The longest `Retry-After` before a retry. For a longer time, the SDK drops the batch. The default is 10
    /// seconds.
    pub fn max_retry_wait(mut self, wait: Duration) -> Self {
        self.max_retry_wait = wait;
        self
    }

    /// The time with no send after a failed send. The default is 60 seconds, and the minimum is 1.
    pub fn outage_pause(mut self, pause: Duration) -> Self {
        self.outage_pause = pause.max(MIN_OUTAGE_PAUSE);
        self
    }

    /// The events that the queue keeps. A full queue drops the new events. The default is 500.
    pub fn max_queue_size(mut self, events: usize) -> Self {
        self.max_queue_size = events.max(1);
        self
    }

    /// The bytes that the queue keeps. The default is 10 MiB.
    pub fn max_queue_bytes(mut self, bytes: usize) -> Self {
        self.max_queue_bytes = bytes.max(1);
        self
    }

    /// Compresses a body larger than 1 KiB with gzip. The default is `true`.
    pub fn compress(mut self, compress: bool) -> Self {
        self.compress = compress;
        self
    }

    /// A function that gets the log lines of the SDK. By default, they go to stderr.
    pub fn logger(mut self, function: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.logger = Some(Arc::new(function));
        self
    }

    /// Another way to send the events, for example a [`MemoryTransport`](crate::MemoryTransport) in a test.
    pub fn transport(mut self, transport: impl Transport) -> Self {
        self.transport = Some(Arc::new(transport));
        self
    }

    /// The options with the environment variables in the empty places.
    pub(crate) fn with_env(mut self, env: &dyn Fn(&str) -> Option<String>) -> Self {
        let trimmed = |text: String| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let text = |value: Option<String>, name: &str| value.map_or_else(|| env(name), Some).and_then(trimmed);
        let switch = |value: Option<bool>, name: &str| {
            let is_true = |text: String| !matches!(text.to_lowercase().as_str(), "0" | "false" | "no" | "off");
            value.or_else(|| env(name).and_then(trimmed).map(is_true))
        };
        self.url = text(self.url, "MOTHTRAP_URL");
        self.key = text(self.key, "MOTHTRAP_KEY");
        self.enabled = switch(self.enabled, "MOTHTRAP_ENABLED").or(Some(true));
        self.debug = switch(self.debug, "MOTHTRAP_DEBUG").or(Some(false));
        self.environment = text(self.environment, "MOTHTRAP_ENVIRONMENT").or_else(|| Some("production".to_owned()));
        self.release = text(self.release, "MOTHTRAP_RELEASE").or_else(|| {
            let root = self.project_root.clone().or_else(|| std::env::current_dir().ok())?;
            git::short_commit(&root)
        });
        self.dist = self.dist.and_then(trimmed);
        self.server_name = self
            .server_name
            .and_then(trimmed)
            .or_else(|| hostname::get().ok()?.into_string().ok().and_then(trimmed));
        self
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    pub(crate) fn is_debug(&self) -> bool {
        self.debug.unwrap_or(false)
    }

    /// True when the SDK sends this request header. The name is in lowercase.
    #[cfg_attr(
        not(any(test, feature = "tower")),
        expect(dead_code, reason = "only the `tower` layer reads headers")
    )]
    pub(crate) fn allows_header(&self, name: &str) -> bool {
        HEADERS.contains(&name)
            || self
                .request_headers
                .iter()
                .any(|header| header.eq_ignore_ascii_case(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str) -> Option<String> {
        let value = match name {
            "MOTHTRAP_URL" => " https://errors.example.com ",
            "MOTHTRAP_KEY" => "mts_env",
            "MOTHTRAP_ENVIRONMENT" => "staging",
            "MOTHTRAP_RELEASE" => "shop@1",
            "MOTHTRAP_ENABLED" => "Off",
            "MOTHTRAP_DEBUG" => "1",
            _ => return None,
        };
        Some(value.to_owned())
    }

    #[test]
    fn the_environment_fills_the_empty_options() {
        let options = Options::new().with_env(&env);
        assert_eq!(options.url.as_deref(), Some("https://errors.example.com"));
        assert_eq!(options.key.as_deref(), Some("mts_env"));
        assert_eq!(options.environment.as_deref(), Some("staging"));
        assert_eq!(options.release.as_deref(), Some("shop@1"));
        assert!(!options.is_enabled() && options.is_debug());
        assert!(options.server_name.is_some());
    }

    #[test]
    fn an_option_wins_over_the_environment() {
        let options = Options::new()
            .url("https://a.test")
            .key("k")
            .environment("test")
            .release("r")
            .server_name("web-1")
            .enabled(true)
            .debug(false)
            .with_env(&env);
        assert_eq!(options.url.as_deref(), Some("https://a.test"));
        assert_eq!(options.key.as_deref(), Some("k"));
        assert_eq!(options.environment.as_deref(), Some("test"));
        assert_eq!(options.release.as_deref(), Some("r"));
        assert_eq!(options.server_name.as_deref(), Some("web-1"));
        assert!(options.is_enabled() && !options.is_debug());
    }

    #[test]
    fn the_defaults_with_no_environment() {
        let options = Options::new().environment(" ").with_env(&|_| None);
        assert_eq!((options.url.as_deref(), options.key.as_deref()), (None, None));
        assert_eq!(options.environment.as_deref(), Some("production"));
        assert!(options.is_enabled() && !options.is_debug() && options.scrub && options.send_user_ip);
        assert_eq!(options.max_breadcrumbs, 50);
        assert_eq!(options.timeout, Duration::from_secs(5));
        assert_eq!(options.shutdown_timeout, Duration::from_secs(2));
    }

    #[test]
    fn a_number_out_of_its_range_gets_the_nearest_value() {
        let options = Options::new()
            .sample_rate(7.0)
            .max_breadcrumbs(1000)
            .context_lines(50)
            .timeout(Duration::from_secs(99))
            .outage_pause(Duration::ZERO)
            .max_queue_size(0)
            .max_queue_bytes(0);
        assert!((options.sample_rate - 1.0).abs() < f64::EPSILON);
        assert_eq!((options.max_breadcrumbs, options.context_lines), (100, 5));
        assert_eq!(options.timeout, Duration::from_secs(10));
        assert_eq!(options.outage_pause, Duration::from_secs(1));
        assert_eq!((options.max_queue_size, options.max_queue_bytes), (1, 1));
        assert!((Options::new().sample_rate(f64::NAN).sample_rate - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn the_debug_output_has_no_key_and_no_login() {
        let options = Options::new()
            .url("https://ana:hunter2@errors.example.com/x")
            .key("mts_0123456789abcdef0123456789abcdef");
        for text in [format!("{options:?}"), format!("{options:#?}")] {
            assert!(!text.contains("0123456789") && !text.contains("hunter2"), "{text}");
            assert!(
                text.contains("errors.example.com") && text.contains("[Filtered]"),
                "{text}"
            );
        }
    }

    #[test]
    fn the_header_allow_list() {
        let options = Options::new().request_headers(["X-Tenant", " "]);
        assert!(options.allows_header("user-agent") && options.allows_header("x-tenant"));
        for name in ["cookie", "authorization", "x-forwarded-for", ""] {
            assert!(!options.allows_header(name), "{name}");
        }
    }
}
