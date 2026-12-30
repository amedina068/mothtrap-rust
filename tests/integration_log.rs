//! The logger for the `log` crate.

#![cfg(feature = "log")]
#![allow(clippy::unwrap_used, reason = "a test stops at the first failure")]

mod common;

use std::sync::{Mutex, Once};

use common::{Lines, Server, in_memory, lock, one_at_a_time, sent};
use log::{Level as LogLevel, LevelFilter, Log, Metadata, Record};
use mothtrap::integrations::log::SdkLogger;
use mothtrap::{Level, json};

static APP: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The logger of the app. It takes a warning and an error, and each line of the HTTP client.
struct AppLogger;

impl Log for AppLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= LogLevel::Warn || !metadata.target().starts_with("integration_log")
    }

    fn log(&self, record: &Record<'_>) {
        lock(&APP).push(format!("{} {}", record.target(), record.args()));
    }

    fn flush(&self) {}
}

fn install() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| SdkLogger::new(AppLogger).install(LevelFilter::Trace).unwrap());
    lock(&APP).clear();
}

#[test]
fn an_error_is_an_event_and_the_app_keeps_its_logger() {
    let _one = one_at_a_time();
    install();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let line = line!() + 4;
    mothtrap::with_isolated_scope(|_| {
        log::debug!("not here");
        log::info!(items = 2; "The cart has 2 items");
        log::error!(order = 42, name = "Ana"; "The order failed");
    });
    let events = sent(&transport);
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(
        (event.level, event.logger.as_deref()),
        (Level::Error, Some("integration_log"))
    );
    assert_eq!(event.message.as_ref().unwrap().formatted, "The order failed");
    assert_eq!(event.contexts["fields"], json!({"order": 42, "name": "Ana"}));
    assert_eq!(event.stacktrace.as_ref().unwrap().frames[0].line, Some(line));
    assert_eq!(event.breadcrumbs.len(), 1);
    assert_eq!(event.breadcrumbs[0].data["items"], 2);
    let own: Vec<_> = lock(&APP)
        .iter()
        .filter(|line| line.starts_with("integration_log"))
        .cloned()
        .collect();
    assert_eq!(own, ["integration_log The order failed"]);
}

#[test]
fn an_error_field_gives_the_exceptions() {
    let _one = one_at_a_time();
    install();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let failure = std::io::Error::from(std::io::ErrorKind::NotFound);
    log::error!(error:err = failure; "The order failed");
    let event = sent(&transport).remove(0);
    assert_eq!(event.exceptions[0].kind.as_deref(), Some("std::io::Error"));
    let mechanism = event.exceptions[0].mechanism.as_ref().unwrap();
    assert_eq!((mechanism.kind.as_str(), mechanism.handled), ("log", Some(true)));
    let function = event.exceptions[0].frames[0].function.as_deref();
    assert_eq!(function, Some("an_error_field_gives_the_exceptions"));
}

/// The HTTP client of the SDK writes log lines. They must not make events, and they must not have the key.
#[test]
fn the_lines_of_the_http_client_have_no_key() {
    let _one = one_at_a_time();
    install();
    let server = Server::start([]);
    let lines = Lines::default();
    let _guard = mothtrap::init(server.options().debug(true).logger(lines.writer()));
    log::error!("The order failed");
    assert!(mothtrap::flush(common::LONG));
    assert_eq!(server.received().len(), 1);
    let app = lock(&APP).clone();
    assert!(app.iter().any(|line| line.starts_with("ureq")), "{app:?}");
    assert!(
        !app.iter()
            .chain(&lines.all())
            .any(|line| line.contains("0123456789abcdef")),
        "{app:?}"
    );
    let batch = server.received()[0].json();
    assert!(batch["items"][0]["data"].get("breadcrumbs").is_none(), "{batch}");
}
