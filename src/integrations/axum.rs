//! A layer for [`axum`](https://docs.rs/axum), with the route of the request.

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};

use axum::body::Body;
use axum::extract::{ConnectInfo, MatchedPath, OriginalUri};
use http::Uri;
use http::request::Parts;

use super::tower::{Mode, RecordedBody, RequestLayer, sealed};

/// Gives each request its own scope, as [`RequestLayer`] does. The transaction of an event is the method and the route,
/// for example `POST /orders/{id}`.
///
/// Give it to `Router::layer`. It is the last layer that you add, so the events of the other layers get the data too.
///
/// ```
/// use axum::{Router, routing::get};
///
/// let app: Router = Router::new()
///     .route("/orders/{id}", get(|| async { "an order" }))
///     .layer(mothtrap::integrations::axum::layer());
/// ```
///
/// The address of the client comes from `into_make_service_with_connect_info::<SocketAddr>()`, or from a
/// [`ClientAddress`](super::tower::ClientAddress).
pub fn layer() -> RequestLayer<Axum> {
    RequestLayer::with_mode()
}

/// The mode of [`layer`].
#[derive(Debug)]
pub struct Axum(Infallible);

impl sealed::Sealed for Axum {}

impl Mode<Body> for Axum {
    type Body = Body;
    const NAME: &'static str = "axum";

    fn wrap(body: RecordedBody<Body>) -> Body {
        if body.has_copy() {
            Body::new(body.started())
        } else {
            body.into_inner()
        }
    }

    fn route(parts: &Parts) -> Option<String> {
        parts
            .extensions
            .get::<MatchedPath>()
            .map(|path| path.as_str().to_owned())
    }

    fn address(parts: &Parts) -> Option<IpAddr> {
        let info = parts.extensions.get::<ConnectInfo<SocketAddr>>();
        info.map(|ConnectInfo(address)| address.ip())
    }

    fn uri(parts: &Parts) -> &Uri {
        // A nested router removes the start of the path.
        parts
            .extensions
            .get::<OriginalUri>()
            .map_or(&parts.uri, |OriginalUri(uri)| uri)
    }
}
