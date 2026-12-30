//! A [`tower`](https://docs.rs/tower) layer for the servers that use the `http` types.

use std::convert::Infallible;
use std::fmt;
use std::marker::PhantomData;
use std::net::IpAddr;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Buf;
use http::request::Parts;
use http::{Request, Uri};
use http_body::{Body, Frame, SizeHint};
use pin_project_lite::pin_project;
use tower_layer::Layer;
use tower_service::Service;

use crate::busy::guarded;
use crate::client;
use crate::request::{BodyCopy, RequestData};
use crate::scope::{Scope, Scoped, in_task};

/// Gives each request its own scope with the data of the request.
///
/// An event of the request gets the method, the URL, the query, the headers of the allow list and the address of the
/// client. A panic of the handler becomes an event, and then it continues as before.
///
/// The layer changes no request and no answer, and it captures no error answer. Capture the errors of the app with
/// [`capture_error`](crate::capture_error), or with the `tracing` or the `log` feature.
///
/// For `axum`, use [`integrations::axum::layer`](crate::integrations::axum::layer): it also finds the route.
#[cfg_attr(
    not(feature = "axum"),
    doc = "\n\n[`integrations::axum::layer`]: https://docs.rs/mothtrap"
)]
///
/// ```
/// use mothtrap::integrations::tower::RequestLayer;
/// use tower::ServiceBuilder;
///
/// # async fn answer(_: http::Request<String>) -> Result<http::Response<String>, std::convert::Infallible> {
/// #     Ok(http::Response::new(String::new()))
/// # }
/// let service = ServiceBuilder::new()
///     .layer(RequestLayer::new())
///     .service_fn(answer);
/// # let _ = service;
/// ```
pub struct RequestLayer<M = KeepBody> {
    mode: PhantomData<fn() -> M>,
}

impl RequestLayer {
    /// A layer that does not read the body. An event has `body_omitted` in its request.
    pub fn new() -> Self {
        Self::with_mode()
    }

    /// Copies the body while the app reads it, so an event can have it. It needs the option
    /// [`request_body`](crate::Options::request_body).
    ///
    /// The body of the request then has the type [`RecordedBody`].
    pub fn record_body(self) -> RequestLayer<RecordBody> {
        RequestLayer::with_mode()
    }
}

impl<M> RequestLayer<M> {
    pub(crate) fn with_mode() -> Self {
        Self { mode: PhantomData }
    }
}

impl Default for RequestLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl<M> Clone for RequestLayer<M> {
    fn clone(&self) -> Self {
        Self::with_mode()
    }
}

impl<M> fmt::Debug for RequestLayer<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestLayer").finish_non_exhaustive()
    }
}

impl<S, M> Layer<S> for RequestLayer<M> {
    type Service = RequestService<S, M>;

    fn layer(&self, inner: S) -> Self::Service {
        RequestService {
            inner,
            mode: PhantomData,
        }
    }
}

/// The service of [`RequestLayer`].
pub struct RequestService<S, M = KeepBody> {
    inner: S,
    mode: PhantomData<fn() -> M>,
}

impl<S: Clone, M> Clone for RequestService<S, M> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            mode: PhantomData,
        }
    }
}

impl<S, M> fmt::Debug for RequestService<S, M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestService").finish_non_exhaustive()
    }
}

impl<S, M, B> Service<Request<B>> for RequestService<S, M>
where
    M: Mode<B>,
    S: Service<Request<M::Body>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Scoped<S::Future>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        let scope = Scope::new();
        let (parts, body) = request.into_parts();
        let copy = guarded(|| fill::<M, B>(&scope, &parts)).flatten();
        let request = Request::from_parts(parts, M::wrap(RecordedBody { inner: body, copy }));
        let future = {
            let _entered = scope.enter();
            let _task = in_task();
            self.inner.call(request)
        };
        scope.wrap(future)
    }
}

/// Puts the request into the scope.
fn fill<M: Mode<B>, B>(scope: &Scope, parts: &Parts) -> Option<BodyCopy> {
    let client = client::current().filter(|client| client.is_enabled())?;
    client.add_integration(M::NAME);
    if let Some(template) = M::route(parts) {
        scope.set_transaction(format!("{} {template}", parts.method));
    }
    let given = parts.extensions.get::<ClientAddress>().map(|address| address.0);
    let address = given.or_else(|| M::address(parts));
    let data = RequestData::read(parts, M::uri(parts), address, client.options(), M::CAN_COPY);
    let copy = data.body();
    scope.set_request(data);
    copy
}

/// The address of the client, as an extension of the request.
///
/// Behind a proxy, a layer of the app can read the address from a header and put it here. It must come before
/// [`RequestLayer`]. Trust the header only when your proxy sets it.
///
/// ```
/// use mothtrap::integrations::tower::ClientAddress;
///
/// let mut request = http::Request::new(());
/// request.extensions_mut().insert(ClientAddress([203, 0, 113, 7].into()));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientAddress(pub IpAddr);

/// How [`RequestLayer`] reads a request. The app cannot implement it.
pub trait Mode<B>: sealed::Sealed {
    /// The body that the app gets.
    type Body;
    #[doc(hidden)]
    const NAME: &'static str = "tower";
    #[doc(hidden)]
    const CAN_COPY: bool = true;
    #[doc(hidden)]
    fn wrap(body: RecordedBody<B>) -> Self::Body;
    #[doc(hidden)]
    fn route(_: &Parts) -> Option<String> {
        None
    }
    #[doc(hidden)]
    fn address(_: &Parts) -> Option<IpAddr> {
        None
    }
    #[doc(hidden)]
    fn uri(parts: &Parts) -> &Uri {
        &parts.uri
    }
}

pub(crate) mod sealed {
    pub trait Sealed {}
}

/// The mode of [`RequestLayer::new`].
#[derive(Debug)]
pub struct KeepBody(Infallible);

impl sealed::Sealed for KeepBody {}

impl<B> Mode<B> for KeepBody {
    type Body = B;
    const CAN_COPY: bool = false;

    fn wrap(body: RecordedBody<B>) -> B {
        body.inner
    }
}

/// The mode of [`RequestLayer::record_body`].
#[derive(Debug)]
pub struct RecordBody(Infallible);

impl sealed::Sealed for RecordBody {}

impl<B: Body> Mode<B> for RecordBody {
    type Body = RecordedBody<B>;

    fn wrap(body: RecordedBody<B>) -> RecordedBody<B> {
        body.started()
    }
}

pin_project! {
    /// A body that the SDK copies while the app reads it.
    pub struct RecordedBody<B> {
        #[pin]
        inner: B,
        copy: Option<BodyCopy>,
    }
}

impl<B> RecordedBody<B> {
    /// The body of before. The SDK then copies no more bytes.
    pub fn into_inner(self) -> B {
        self.inner
    }

    #[cfg(feature = "axum")]
    pub(crate) fn has_copy(&self) -> bool {
        self.copy.is_some()
    }
}

impl<B: Body> RecordedBody<B> {
    /// A server does not always read an empty body.
    pub(crate) fn started(self) -> Self {
        if let Some(copy) = self.copy.as_ref().filter(|_| self.inner.is_end_stream()) {
            copy.end();
        }
        self
    }
}

impl<B> fmt::Debug for RecordedBody<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordedBody").finish_non_exhaustive()
    }
}

impl<B: Body> Body for RecordedBody<B> {
    type Data = B::Data;
    type Error = B::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.project();
        let mut inner = this.inner;
        let frame = inner.as_mut().poll_frame(context);
        if let Some(copy) = this.copy {
            match &frame {
                Poll::Ready(Some(Ok(frame))) => {
                    if let Some(data) = frame.data_ref() {
                        let chunk = data.chunk();
                        copy.push((chunk.len() == data.remaining()).then_some(chunk));
                    }
                    // The app does not always ask for the end.
                    if inner.is_end_stream() {
                        copy.end();
                    }
                }
                Poll::Ready(None) => copy.end(),
                Poll::Ready(Some(Err(_))) | Poll::Pending => {}
            }
        }
        frame
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}
