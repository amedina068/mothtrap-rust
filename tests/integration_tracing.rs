//! The `tracing` layer.

#![cfg(feature = "tracing")]
#![allow(clippy::unwrap_used, reason = "a test stops at the first failure")]

mod common;

use std::error::Error;

use common::{in_memory, one_at_a_time, sent};
use mothtrap::integrations::tracing::{TracingLayer, layer};
use mothtrap::{BreadcrumbType, Level, json};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::layer::SubscriberExt as _;

fn with_layer(layer: TracingLayer, work: impl FnOnce()) {
    let subscriber = tracing_subscriber::registry().with(layer);
    tracing::subscriber::with_default(subscriber, || mothtrap::with_isolated_scope(|_| work()));
}

#[test]
fn an_error_is_an_event_and_the_lower_levels_are_breadcrumbs() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let line = line!() + 5;
    with_layer(layer(), || {
        tracing::debug!("not here");
        tracing::info!(target: "shop::cart", items = 2, "The cart has {} items", 2);
        tracing::warn!("The stock is low");
        tracing::error!(order = 42, ok = false, name = "Ana", "The order failed");
    });
    let events = sent(&transport);
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(
        (event.level, event.logger.as_deref()),
        (Level::Error, Some("integration_tracing"))
    );
    assert_eq!(event.message.as_ref().unwrap().formatted, "The order failed");
    assert_eq!(
        event.contexts["fields"],
        json!({"order": 42, "ok": false, "name": "Ana"})
    );
    let frames = &event.stacktrace.as_ref().unwrap().frames;
    assert_eq!((frames.len(), frames[0].line), (1, Some(line)));
    let [info, warning] = event.breadcrumbs.as_slice() else {
        panic!("{:?}", event.breadcrumbs);
    };
    assert_eq!(info.message.as_deref(), Some("The cart has 2 items"));
    assert_eq!(
        (info.category.as_deref(), info.level),
        (Some("shop::cart"), Level::Info)
    );
    assert_eq!((&info.data["items"], info.kind), (&json!(2), BreadcrumbType::Default));
    assert_eq!(warning.level, Level::Warning);
}

#[test]
fn an_error_field_gives_the_exceptions() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let failure = std::io::Error::other("a".parse::<i32>().unwrap_err());
    let error: &(dyn Error + 'static) = &failure;
    with_layer(layer(), || {
        tracing::info!(error, "A first try");
        tracing::error!(error, "The order failed");
        tracing::error!(error);
        tracing::error!(error = %error, "A text only");
    });
    let events = sent(&transport);
    // The second line about the same error is a repeat.
    assert_eq!(events.len(), 2);
    let event = &events[0];
    assert_eq!(event.breadcrumbs[0].data["error"], "invalid digit found in string");
    assert_eq!(event.message.as_ref().unwrap().formatted, "The order failed");
    assert!(event.stacktrace.is_none() && !event.contexts.contains_key("fields"));
    let kinds: Vec<_> = event
        .exceptions
        .iter()
        .filter_map(|error| error.kind.as_deref())
        .collect();
    assert_eq!(kinds[0], "std::io::Error");
    let mechanism = event.exceptions[0].mechanism.as_ref().unwrap();
    assert_eq!((mechanism.kind.as_str(), mechanism.handled), ("tracing", Some(true)));
    let frame = &event.exceptions[0].frames[0];
    assert!(
        frame
            .function
            .as_deref()
            .unwrap()
            .starts_with("an_error_field_gives_the_exceptions"),
        "{frame:?}"
    );
    assert!(events[1].exceptions.is_empty());
    assert_eq!(events[1].contexts["fields"]["error"], "invalid digit found in string");
}

#[test]
fn an_error_that_the_app_captured_is_not_a_second_event() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let failure = std::io::Error::other("full");
    with_layer(layer(), || {
        mothtrap::capture_error(&failure);
        let error: &(dyn Error + 'static) = &failure;
        tracing::error!(error, "The order failed");
    });
    assert_eq!(sent(&transport).len(), 1);
}

#[test]
fn the_fields_of_the_spans_are_a_context() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    with_layer(layer(), || {
        let request = tracing::info_span!("request", method = "POST", user = tracing::field::Empty);
        request.record("user", 7);
        let _request = request.enter();
        let _query = tracing::debug_span!("query").entered();
        tracing::error!("The query failed");
    });
    let event = sent(&transport).remove(0);
    assert_eq!(
        event.contexts["spans"],
        json!({"path": "request > query", "request": {"method": "POST", "user": 7}})
    );
}

#[test]
fn the_app_can_change_the_levels() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options.ignore_loggers(["noisy"]));
    let layer = layer()
        .event_level(tracing::Level::WARN)
        .breadcrumb_level(LevelFilter::OFF);
    with_layer(layer, || {
        tracing::info!("a");
        tracing::warn!("b");
        tracing::error!(target: "noisy::module", "c");
        tracing::error!(code = 5);
    });
    let events = sent(&transport);
    let texts: Vec<_> = events
        .iter()
        .map(|event| event.message.as_ref().unwrap().formatted.as_str())
        .collect();
    assert_eq!(texts, ["b", "code=5"]);
    assert_eq!(events[0].level, Level::Warning);
    assert!(events[1].breadcrumbs.is_empty());
}
