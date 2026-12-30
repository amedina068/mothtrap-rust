//! An axum app with the layer of the SDK, for the scenarios with a request.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;

use crate::Failure;

/// Starts the app and sends one request to it.
pub fn request(scenario: &'static str, headers: &[(&str, &str)], body: &str) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let address = listener.local_addr().unwrap();
    let checkout = move |_body: String| async move {
        mothtrap::capture_error(&Failure::new(format!("contract {scenario}")));
        StatusCode::INTERNAL_SERVER_ERROR
    };
    let app = Router::new()
        .route("/checkout/{id}", post(checkout))
        .layer(mothtrap::integrations::axum::layer())
        .into_make_service_with_connect_info::<SocketAddr>();
    runtime.spawn(async move { axum::serve(listener, app).await });
    let answer = send(address, headers, body);
    assert!(answer.starts_with("HTTP/1.1 500"), "{answer}");
    runtime.shutdown_background();
}

fn send(address: SocketAddr, headers: &[(&str, &str)], body: &str) -> String {
    let mut text = format!(
        "POST /checkout/77?coupon=summer HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        text += &format!("{name}: {value}\r\n");
    }
    let mut stream = TcpStream::connect(address).unwrap();
    stream.write_all(format!("{text}\r\n{body}").as_bytes()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}
