//! The `tower` layer with a service of the test.

#![cfg(feature = "tower")]
#![allow(clippy::unwrap_used, reason = "a test stops at the first failure")]

mod common;

use std::convert::Infallible;

use common::{in_memory, one_at_a_time, sent};
use http::{Request, Response};
use http_body_util::{BodyExt as _, Full};
use mothtrap::integrations::tower::{ClientAddress, RecordedBody, RequestLayer};
use mothtrap::{BodyOmitted, Level, RequestBody, json};
use tower::{Layer as _, ServiceExt as _, service_fn};

type Body = Full<bytes::Bytes>;

fn request() -> Request<Body> {
    let mut request = Request::post("https://shop.example.com/orders/7?coupon=summer")
        .header("content-type", "application/json")
        .header("accept", "text/html")
        .header("cookie", "session=1")
        .body(Body::from(r#"{"name": "Ana", "password": "hunter2"}"#))
        .unwrap();
    request.extensions_mut().insert(ClientAddress([203, 0, 113, 7].into()));
    request
}

fn run<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Runtime::new().unwrap().block_on(future)
}

#[test]
fn an_event_has_the_request() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let service = service_fn(|_: Request<Body>| async {
        mothtrap::set_tag("inside", 1);
        tokio::task::yield_now().await;
        mothtrap::capture_message("inside", Level::Error);
        Ok::<_, Infallible>(Response::new(()))
    });
    run(RequestLayer::new().layer(service).oneshot(request())).unwrap();
    mothtrap::capture_message("outside", Level::Error);
    let events = sent(&transport);
    let found = events[0].request.as_ref().unwrap();
    assert_eq!(found.method.as_deref(), Some("POST"));
    assert_eq!(found.url.as_deref(), Some("https://shop.example.com/orders/7"));
    assert_eq!(found.query, Some(json!({"coupon": "summer"})));
    assert_eq!(found.headers["Accept"], "text/html");
    assert!(!found.headers.contains_key("Cookie"));
    assert_eq!(
        (found.body.as_ref(), found.body_omitted),
        (None, Some(BodyOmitted::Policy))
    );
    assert_eq!(
        events[0].user.as_ref().unwrap().ip_address.as_deref(),
        Some("203.0.113.7")
    );
    assert_eq!(events[0].transaction, None);
    assert!(events[1].request.is_none() && events[1].tags.is_empty() && events[1].user.is_none());
}

#[test]
fn the_layer_can_copy_the_body() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options.request_body(RequestBody::Small).send_user_ip(false));
    let service = service_fn(|request: Request<RecordedBody<Body>>| async {
        mothtrap::capture_message("before", Level::Error);
        let bytes = request.into_body().collect().await.unwrap().to_bytes();
        assert!(bytes.ends_with(b"\"hunter2\"}"));
        mothtrap::capture_message("after", Level::Error);
        Ok::<_, Infallible>(Response::new(()))
    });
    run(RequestLayer::new().record_body().layer(service).oneshot(request())).unwrap();
    let events = sent(&transport);
    let before = events[0].request.as_ref().unwrap();
    assert_eq!(
        (before.body.as_ref(), before.body_omitted),
        (None, Some(BodyOmitted::NotRead))
    );
    let after = events[1].request.as_ref().unwrap();
    assert_eq!(after.body, Some(json!({"name": "Ana", "password": "[Filtered]"})));
    assert_eq!(after.body_omitted, None);
    assert!(events[1].user.is_none());
}

#[test]
fn a_panic_of_the_service_continues() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let service = service_fn(|request: Request<Body>| async move {
        assert!(request.uri().path() != "/orders/7", "a test panic");
        Ok::<_, Infallible>(Response::new(()))
    });
    let service = RequestLayer::new().layer(service);
    let result = run(async { tokio::spawn(service.oneshot(request())).await });
    assert!(result.unwrap_err().is_panic());
    let event = sent(&transport).remove(0);
    assert_eq!(
        (event.level, event.exceptions[0].message.as_deref()),
        (Level::Error, Some("a test panic"))
    );
    assert!(event.request.is_some());
}

#[test]
fn the_layer_does_nothing_before_init() {
    let _one = one_at_a_time();
    let service = service_fn(|_: Request<Body>| async { Ok::<_, Infallible>(Response::new(7)) });
    let answer = run(RequestLayer::new().layer(service).oneshot(request())).unwrap();
    assert_eq!(answer.into_body(), 7);
}
