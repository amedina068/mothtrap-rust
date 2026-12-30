//! The layer for `axum`.

#![cfg(feature = "axum")]
#![allow(clippy::unwrap_used, reason = "a test stops at the first failure")]

mod common;

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};

use axum::body::Body;
use axum::extract::Path;
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use common::{in_memory, one_at_a_time, sent};
use mothtrap::integrations::axum::layer;
use mothtrap::{Level, RequestBody, Value, json};
use tower::ServiceExt as _;

async fn fail(Path(id): Path<u32>) -> StatusCode {
    mothtrap::capture_message(format!("Order {id} failed"), Level::Error);
    StatusCode::INTERNAL_SERVER_ERROR
}

#[test]
fn the_transaction_is_the_route() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let app = Router::new()
        .nest("/api", Router::new().route("/orders/{id}", get(fail)))
        .fallback(|| async {
            mothtrap::capture_message("No route", Level::Info);
            StatusCode::NOT_FOUND
        })
        .layer(layer());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for (path, status) in [("/api/orders/7?a=b", 500), ("/other", 404)] {
            let request = Request::get(path)
                .header("host", "shop.example.com")
                .body(Body::empty())
                .unwrap();
            assert_eq!(app.clone().oneshot(request).await.unwrap().status(), status);
        }
    });
    let events = sent(&transport);
    assert_eq!(events[0].transaction.as_deref(), Some("GET /api/orders/{id}"));
    let url = |index: usize| {
        events[index]
            .request
            .as_ref()
            .unwrap()
            .url
            .as_deref()
            .map(str::to_owned)
    };
    assert_eq!(url(0).as_deref(), Some("http://shop.example.com/api/orders/7"));
    assert_eq!(
        (events[1].transaction.as_deref(), url(1).as_deref()),
        (None, Some("http://shop.example.com/other"))
    );
}

/// A real server gives the address of the client.
#[test]
fn a_real_request_has_its_body_and_its_address() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options.request_body(RequestBody::Always));
    let order = |Json(order): Json<Value>| async move {
        assert_eq!(order["name"], "Ana");
        mothtrap::capture_message("The order failed", Level::Error);
        "done"
    };
    let app = Router::new().route("/orders", post(order)).layer(layer());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let address = listener.local_addr().unwrap();
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    runtime.spawn(async move { axum::serve(listener, app).await });
    let body = r#"{"name": "Ana", "token": "abc"}"#;
    let mut stream = TcpStream::connect(address).unwrap();
    write!(
        stream,
        "POST /orders HTTP/1.1\r\nHost: shop.example.com\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.ends_with("done"), "{answer}");
    let event = sent(&transport).remove(0);
    assert_eq!(event.transaction.as_deref(), Some("POST /orders"));
    assert_eq!(
        event.request.unwrap().body,
        Some(json!({"name": "Ana", "token": "[Filtered]"}))
    );
    assert_eq!(event.user.unwrap().ip_address.as_deref(), Some("127.0.0.1"));
}
