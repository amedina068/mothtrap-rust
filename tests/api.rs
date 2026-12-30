//! The public functions, with a transport in memory.

#![allow(clippy::unwrap_used, reason = "a test stops at the first failure")]

mod common;

use std::error::Error;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use common::{LONG, Lines, in_memory, one_at_a_time, sent};
use mothtrap::{Breadcrumb, Event, Exception, Level, Options, Scope, User, Value, json};
use serde::{Serialize, Serializer};

#[derive(Debug)]
#[expect(dead_code, reason = "the `Debug` output shows the field")]
enum OrderError {
    NotFound,
    Payment { order: u32 },
}

impl fmt::Display for OrderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "The order failed")
    }
}

impl Error for OrderError {}

#[derive(Debug)]
struct CheckoutError(OrderError);

impl fmt::Display for CheckoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "The checkout failed")
    }
}

impl Error for CheckoutError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

#[test]
fn the_functions_do_nothing_before_init() {
    let _one = one_at_a_time();
    assert!(mothtrap::capture_error(&OrderError::NotFound).is_none());
    assert!(mothtrap::capture_message("a", Level::Error).is_none());
    assert!(mothtrap::capture_message_with("{a}", Level::Error, json!({"a": 1})).is_none());
    assert!(mothtrap::capture_event(Event::new(Level::Error)).is_none());
    mothtrap::add_breadcrumb(Breadcrumb::new("a"));
    mothtrap::set_user(User::new(1));
    mothtrap::set_tag("before", "init");
    mothtrap::set_context("a", json!({"a": 1}));
    mothtrap::set_extra("a", 1);
    mothtrap::set_fingerprint(["a"]);
    mothtrap::set_transaction("a");
    mothtrap::set_level(Level::Fatal);
    assert_eq!(mothtrap::with_scope(|_| 7), 7);
    assert_eq!(mothtrap::with_isolated_scope(|_| 7), 7);
    assert!(mothtrap::flush(Duration::ZERO) && mothtrap::close(Duration::ZERO));
    assert!(mothtrap::last_event_id().is_none());
    // The calls before `init` leave no data.
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    mothtrap::capture_message("after", Level::Info);
    let event = &sent(&transport)[0];
    assert_eq!(
        (event.level, event.tags.is_empty(), event.user.is_none()),
        (Level::Info, true, true)
    );
}

#[test]
fn an_error_has_its_type_its_sources_and_the_place_of_the_call() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let line = line!() + 1;
    let id = mothtrap::capture_error(&CheckoutError(OrderError::Payment { order: 7 })).unwrap();
    assert_eq!(mothtrap::last_event_id(), Some(id));
    let event = sent(&transport).remove(0);
    assert_eq!((event.level, event.message.as_ref()), (Level::Error, None));
    let [first, second] = event.exceptions.as_slice() else {
        panic!("{:?}", event.exceptions);
    };
    assert_eq!(first.kind.as_deref(), Some("CheckoutError"));
    assert_eq!(
        (first.message.as_deref(), first.module.as_deref()),
        (Some("The checkout failed"), Some("api"))
    );
    let mechanism = first.mechanism.as_ref().unwrap();
    assert_eq!(
        (mechanism.kind.as_str(), mechanism.handled, mechanism.exception_id),
        ("generic", Some(true), Some(0))
    );
    assert_eq!(second.kind.as_deref(), Some("Payment"));
    let mechanism = second.mechanism.as_ref().unwrap();
    assert_eq!((mechanism.kind.as_str(), mechanism.handled), ("chained", None));
    assert_eq!(
        (mechanism.source.as_deref(), mechanism.parent_id),
        (Some("source"), Some(0))
    );
    let frame = &first.frames[0];
    assert_eq!(frame.module.as_deref(), Some("api"));
    assert_eq!(
        frame.function.as_deref(),
        Some("an_error_has_its_type_its_sources_and_the_place_of_the_call")
    );
    assert_eq!((frame.line, frame.in_app), (Some(line), None));
    assert_eq!(
        frame.file.as_deref().map(|file| file.replace('\\', "/")).as_deref(),
        Some("tests/api.rs")
    );
    let context = frame.context.as_ref().unwrap();
    assert!(
        context.line.contains("mothtrap::capture_error(&CheckoutError"),
        "{context:?}"
    );
    assert_eq!((context.pre.len(), context.post.len()), (5, 5));
    assert!(second.frames.is_empty());
}

#[test]
fn a_boxed_error_has_the_name_of_its_type() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let boxed: Box<dyn Error + Send + Sync> = Box::new(OrderError::NotFound);
    mothtrap::capture_error(&*boxed);
    let boxed: Box<dyn Error + Send + Sync> = "a text".parse::<i32>().unwrap_err().into();
    mothtrap::capture_error(&*boxed);
    mothtrap::capture_error(&OrderError::NotFound);
    let events = sent(&transport);
    let kinds: Vec<_> = events
        .iter()
        .filter_map(|event| event.exceptions[0].kind.as_deref())
        .collect();
    assert_eq!(kinds, ["NotFound", "ParseIntError", "OrderError::NotFound"]);
}

#[test]
fn a_message_has_a_template() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    #[derive(Serialize)]
    struct Order {
        order: u32,
        password: &'static str,
    }
    let order = Order {
        order: 42,
        password: "hunter2",
    };
    mothtrap::capture_message_with("Order {order} failed with {password}", Level::Critical, &order);
    let event = sent(&transport).remove(0);
    let message = event.message.unwrap();
    assert_eq!(message.formatted, "Order 42 failed with [Filtered]");
    assert_eq!(
        message.template.as_deref(),
        Some("Order {order} failed with {password}")
    );
    assert_eq!(message.params, [json!(42), json!("[Filtered]")]);
    assert_eq!(event.level, Level::Critical);
    assert!(event.stacktrace.is_none());
}

#[test]
fn a_message_can_have_a_stack() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options.attach_stacktrace(true));
    mothtrap::capture_message("a", Level::Error);
    let event = sent(&transport).remove(0);
    assert_eq!(
        event.stacktrace.unwrap().frames[0].function.as_deref(),
        Some("a_message_can_have_a_stack")
    );
}

#[test]
fn an_event_of_the_app_keeps_its_data() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options.environment("test"));
    let mut event = Event::new(Level::Warning);
    event
        .exceptions
        .push(Exception::new("PaymentError", "The bank refused the card"));
    event.environment = Some("own".into());
    mothtrap::with_isolated_scope(|scope| {
        scope.set_tag("a", 1);
        mothtrap::capture_event(event);
    });
    let event = sent(&transport).remove(0);
    assert_eq!(event.exceptions[0].kind.as_deref(), Some("PaymentError"));
    assert_eq!(
        (event.environment.as_deref(), event.tags["a"].as_str()),
        (Some("own"), "1")
    );
    assert_eq!(event.level, Level::Warning);
}

#[test]
fn a_scope_ends_with_its_closure() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    mothtrap::with_isolated_scope(|_| {
        mothtrap::set_tag("outer", 1);
        mothtrap::add_breadcrumb(Breadcrumb::new("step"));
        let id = mothtrap::with_scope(|scope| {
            scope.set_tag("inner", 2);
            scope.set_level(Level::Fatal);
            mothtrap::capture_message("inner", Level::Error)
        });
        assert_eq!(mothtrap::last_event_id(), id);
        mothtrap::capture_message("outer", Level::Error);
        mothtrap::with_isolated_scope(|_| mothtrap::capture_message("isolated", Level::Error));
    });
    let events = sent(&transport);
    let tags: Vec<Vec<_>> = events.iter().map(|event| event.tags.keys().collect()).collect();
    assert_eq!(tags, [vec!["inner", "outer"], vec!["outer"], vec![]]);
    assert_eq!(events[0].level, Level::Fatal);
    assert_eq!((events[0].breadcrumbs.len(), events[2].breadcrumbs.len()), (1, 0));
}

#[test]
fn the_global_scope_goes_into_each_event() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    Scope::global().set_tag("region", "mx");
    std::thread::spawn(|| mothtrap::capture_message("a", Level::Error))
        .join()
        .unwrap();
    Scope::global().clear();
    assert_eq!(sent(&transport)[0].tags["region"], "mx");
}

#[test]
fn two_tasks_at_the_same_time_do_not_share_data() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let task = |name: &'static str, barrier: Arc<tokio::sync::Barrier>| async move {
        mothtrap::set_user(User::new(name));
        mothtrap::add_breadcrumb(Breadcrumb::new(name));
        barrier.wait().await;
        tokio::task::yield_now().await;
        mothtrap::capture_message(name, Level::Info);
    };
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let tasks = ["one", "two"].map(|name| tokio::spawn(mothtrap::isolated(task(name, Arc::clone(&barrier)))));
        for task in tasks {
            task.await.unwrap();
        }
    });
    let events = sent(&transport);
    assert_eq!(events.len(), 2);
    for event in events {
        let name = event.message.unwrap().formatted;
        assert_eq!(event.user.unwrap().id.as_deref(), Some(name.as_str()));
        assert_eq!(event.breadcrumbs.len(), 1);
    }
}

#[test]
fn the_values_of_the_app_have_limits() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    /// A list with no end.
    struct Endless;
    impl Serialize for Endless {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(0..u64::MAX)
        }
    }
    mothtrap::with_isolated_scope(|scope| {
        scope.set_extra("endless", Endless);
        scope.set_extra("text", "x".repeat(1_000_000));
        scope.set_extra("deep", json!([[[[[[[[1]]]]]]]]));
        mothtrap::capture_message("Limits", Level::Error);
    });
    let event = sent(&transport).remove(0);
    let list = event.extra["endless"].as_array().unwrap();
    assert!(list.len() <= 101, "{}", list.len());
    assert_eq!(event.extra["text"].as_str().map(str::len), Some(1024));
    assert_eq!(event.extra["deep"], json!([[[["[Truncated]"]]]]));
}

struct Hostile;

impl fmt::Debug for Hostile {
    fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        panic!("a test panic in Debug")
    }
}

impl fmt::Display for Hostile {
    fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        panic!("a test panic in Display")
    }
}

impl Error for Hostile {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        panic!("a test panic in source")
    }
}

impl Serialize for Hostile {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        panic!("a test panic in Serialize")
    }
}

#[test]
fn no_panic_goes_into_the_app() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let options = options
        .before_breadcrumb(|_| panic!("a test panic in before_breadcrumb"))
        .logger(|_| panic!("a test panic in the logger"));
    let guard = mothtrap::init(options);
    mothtrap::set_extra("a", Hostile);
    mothtrap::set_context("a", Hostile);
    mothtrap::set_tag("a", Hostile);
    mothtrap::add_breadcrumb(Breadcrumb::new("a").data("a", Hostile));
    assert!(mothtrap::capture_error(&Hostile).is_some());
    assert!(mothtrap::capture_message_with("{a}", Level::Error, Hostile).is_some());
    let events = sent(&transport);
    assert_eq!(events.len(), 2, "a panic in a function of the app is not an event");
    assert_eq!(events[0].exceptions[0].kind.as_deref(), Some("Hostile"));
    assert!(events[0].breadcrumbs.is_empty());
    drop(guard);

    struct Broken;
    impl mothtrap::Transport for Broken {
        fn send(&self, _: mothtrap::EventId, _: &Event) {
            panic!("a test panic in the transport")
        }
    }
    let lines = Lines::default();
    let options = Options::new()
        .transport(Broken)
        .before_send(Some)
        .logger(lines.writer());
    let _guard = mothtrap::init(options);
    for _ in 0..2 {
        assert!(mothtrap::capture_message("a", Level::Error).is_some());
        assert!(mothtrap::flush(LONG));
    }
    assert!(!lines.all().is_empty());
    Scope::current().clear();
}

#[test]
fn a_second_init_replaces_the_client() {
    let _one = one_at_a_time();
    let (options, first) = in_memory();
    let first_guard = mothtrap::init(options);
    mothtrap::capture_message("first", Level::Error);
    let (options, second) = in_memory();
    let second_guard = mothtrap::init(options);
    drop(first_guard);
    mothtrap::capture_message("second", Level::Error);
    drop(second_guard);
    let texts = |events: Vec<Event>| -> Vec<_> {
        events
            .into_iter()
            .filter_map(|event| event.message)
            .map(|message| message.formatted)
            .collect()
    };
    assert_eq!(
        (texts(first.events()), texts(second.events())),
        (vec!["first".into()], vec!["second".into()])
    );
    assert!(mothtrap::capture_message("none", Level::Error).is_none());
}

#[test]
fn close_stops_the_sdk() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    mothtrap::capture_message("a", Level::Error);
    assert!(mothtrap::close(LONG));
    assert!(mothtrap::capture_message("b", Level::Error).is_none());
    assert_eq!(transport.events().len(), 1);
}

#[test]
fn an_event_of_the_app_goes_through_before_send() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options.before_send(|mut event| {
        let text = event.message.as_ref()?.formatted.clone();
        event.extra.insert("seen".into(), Value::from(text.as_str()));
        (text != "drop").then_some(event)
    }));
    mothtrap::capture_message("drop", Level::Error);
    mothtrap::capture_message("password=hunter2", Level::Error);
    let events = sent(&transport);
    assert_eq!(events.len(), 1);
    // The scrubber runs first.
    assert_eq!(events[0].extra["seen"], "password=[Filtered]");
}

#[test]
fn the_release_macro_has_the_name_and_the_version_of_the_app() {
    assert_eq!(mothtrap::release!(), concat!("mothtrap@", env!("CARGO_PKG_VERSION")));
}
