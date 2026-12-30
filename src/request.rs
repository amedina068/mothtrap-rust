//! Reads an HTTP request with the header allow list and the body policy (`PROTOCOL.md`, section 10).

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use http::header::{CONTENT_LENGTH, CONTENT_TYPE, HOST};
use http::request::Parts;
use http::{HeaderMap, Uri};
use serde_json::{Map, Value};

use crate::event::{BodyOmitted, Request, Trace, limits};
use crate::lock;
use crate::options::{Options, RequestBody};
use crate::value::{self, DEPTH, KEY, KEYS, MARGIN, STRING, cut};

const SMALL_BODY: usize = 10 * 1024;
const LARGE_BODY: usize = 64 * 1024;

/// The data of the HTTP request that a scope belongs to.
#[derive(Clone, Debug, Default)]
pub(crate) struct RequestData {
    request: Request,
    /// The body that the app reads now.
    body: Option<BodyCopy>,
    /// The address of the client.
    pub(crate) ip_address: Option<String>,
    pub(crate) trace: Option<Trace>,
}

impl RequestData {
    /// Reads the request. With `can_copy`, the caller gives the bytes of the body to [`RequestData::body`].
    pub(crate) fn read(parts: &Parts, uri: &Uri, address: Option<IpAddr>, options: &Options, can_copy: bool) -> Self {
        let headers = &parts.headers;
        let mut request = Request {
            method: Some(method(parts.method.as_str())),
            url: Some(cut(url(uri, headers), limits::URL + MARGIN)),
            headers: allowed(headers, options),
            ..Request::default()
        };
        let query = uri.query().map(query).unwrap_or_default();
        request.query = (!query.is_empty()).then(|| query.into());
        let mut body = None;
        match body_rule(headers, options.request_body) {
            BodyRule::Read(copy) if can_copy => body = Some(copy),
            BodyRule::Read(_) => request.body_omitted = Some(BodyOmitted::NotRead),
            BodyRule::Omit(reason) => request.body_omitted = reason,
        }
        Self {
            request,
            body,
            ip_address: address.map(|address| address.to_canonical().to_string()),
            trace: text(headers, "traceparent").and_then(|text| trace(&text)),
        }
    }

    /// Where the bytes of the body go, when the SDK can send the body.
    pub(crate) fn body(&self) -> Option<BodyCopy> {
        self.body.clone()
    }

    /// The request of an event, with the body that the app read until now.
    pub(crate) fn request(&self) -> Request {
        let mut request = self.request.clone();
        if let Some(body) = &self.body {
            (request.body, request.body_omitted) = body.finish();
        }
        request
    }
}

/// A copy of the body that the app reads.
#[derive(Clone, Debug)]
pub(crate) struct BodyCopy(Arc<Mutex<Bytes>>);

#[derive(Debug)]
struct Bytes {
    data: Vec<u8>,
    limit: usize,
    is_form: bool,
    /// The app read all the body.
    is_done: bool,
    is_lost: bool,
}

impl BodyCopy {
    fn new(limit: usize, is_form: bool) -> Self {
        Self(Arc::new(Mutex::new(Bytes {
            data: Vec::new(),
            limit,
            is_form,
            is_done: false,
            is_lost: false,
        })))
    }

    /// Adds the bytes that the app read. `None` tells that the SDK cannot copy them.
    pub(crate) fn push(&self, bytes: Option<&[u8]>) {
        let mut copy = lock(&self.0);
        match bytes {
            // One more byte tells that the body is too large.
            Some(bytes) => {
                let left = (copy.limit + 1).saturating_sub(copy.data.len());
                copy.data.extend(bytes.iter().take(left));
            }
            None => copy.is_lost = true,
        }
    }

    pub(crate) fn end(&self) {
        lock(&self.0).is_done = true;
    }

    fn finish(&self) -> (Option<Value>, Option<BodyOmitted>) {
        let copy = lock(&self.0);
        if copy.data.len() > copy.limit {
            return (None, Some(BodyOmitted::TooLarge));
        }
        if copy.is_lost || !copy.is_done {
            return (None, Some(BodyOmitted::NotRead));
        }
        let text = String::from_utf8_lossy(&copy.data);
        if copy.is_form {
            return (Some(query(&text).into()), None);
        }
        let body = match serde_json::from_str(&text) {
            Ok(body @ (Value::Array(_) | Value::Object(_))) => Some(value::serialize(&body, DEPTH)),
            _ => (!text.is_empty()).then(|| cut(text.into_owned(), STRING + MARGIN).into()),
        };
        (body, None)
    }
}

enum BodyRule {
    Read(BodyCopy),
    Omit(Option<BodyOmitted>),
}

/// The body policy. The SDK sends only JSON and forms.
fn body_rule(headers: &HeaderMap, policy: RequestBody) -> BodyRule {
    let limit = match policy {
        RequestBody::Never => return BodyRule::Omit(Some(BodyOmitted::Policy)),
        RequestBody::Small => SMALL_BODY,
        RequestBody::Always => LARGE_BODY,
    };
    let kind = text(headers, CONTENT_TYPE.as_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let length: Option<u64> = text(headers, CONTENT_LENGTH.as_str()).and_then(|length| length.trim().parse().ok());
    let is_form = kind.contains("application/x-www-form-urlencoded");
    let is_text = is_form || kind.contains("json");
    if kind.contains("multipart/form-data") || (!is_text && length.is_some_and(|length| length > 0)) {
        return BodyRule::Omit(Some(BodyOmitted::Binary));
    }
    if length.is_some_and(|length| length > limit as u64) {
        return BodyRule::Omit(Some(BodyOmitted::TooLarge));
    }
    if is_text {
        BodyRule::Read(BodyCopy::new(limit, is_form))
    } else {
        BodyRule::Omit(None)
    }
}

/// The text of a header. A header with many values gets one text.
fn text(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut values = headers
        .get_all(name)
        .iter()
        .map(|value| String::from_utf8_lossy(value.as_bytes()));
    let first = values.next()?.into_owned();
    Some(values.fold(first, |text, value| text + ", " + &value))
}

/// The headers of the allow list, with their usual case.
fn allowed(headers: &HeaderMap, options: &Options) -> BTreeMap<String, String> {
    let names = headers.keys().map(http::HeaderName::as_str);
    let names = names.filter(|name| options.allows_header(name));
    names
        .filter_map(|name| Some((header_case(name), cut(text(headers, name)?, limits::HEADER + MARGIN))))
        .collect()
}

/// `X-Request-Id` for `x-request-id`.
fn header_case(name: &str) -> String {
    let mut is_start = true;
    name.chars()
        .map(|letter| {
            let cased = if is_start { letter.to_ascii_uppercase() } else { letter };
            is_start = letter == '-';
            cased
        })
        .collect()
}

fn method(name: &str) -> String {
    let name = name.to_ascii_uppercase();
    let letters: String = name.chars().filter(char::is_ascii_uppercase).take(16).collect();
    if letters.is_empty() { "GET".to_owned() } else { letters }
}

/// The URL with no query. In HTTP/1, a request has only a path and a `Host` header.
fn url(uri: &Uri, headers: &HeaderMap) -> String {
    let scheme = uri.scheme_str().unwrap_or("http");
    let host = uri.authority().map(|host| host.as_str().to_owned());
    let host = host.or_else(|| text(headers, HOST.as_str()));
    let host = host.filter(|host| !host.is_empty());
    format!("{scheme}://{}{}", host.as_deref().unwrap_or("localhost"), uri.path())
}

/// Reads a query or a form. A name with many values keeps a list.
fn query(text: &str) -> Map<String, Value> {
    let mut fields = Map::new();
    for pair in text.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let name = cut(decode(name), KEY);
        let value = Value::from(cut(decode(value), STRING + MARGIN));
        let count = fields.len();
        match fields.get_mut(&name) {
            Some(Value::Array(values)) if values.len() < KEYS => values.push(value),
            Some(Value::Array(_)) => {}
            Some(first) => *first = vec![first.take(), value].into(),
            None if count < KEYS => {
                fields.insert(name, value);
            }
            None => {}
        }
    }
    fields
}

/// Decodes `%20` and `+`.
fn decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        let code = (byte == b'%')
            .then(|| std::str::from_utf8(after.get(..2)?).ok())
            .flatten()
            .filter(|code| code.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|code| u8::from_str_radix(code, 16).ok());
        if let Some(code) = code {
            bytes.push(code);
            rest = after.get(2..).unwrap_or_default();
        } else {
            bytes.push(if byte == b'+' { b' ' } else { byte });
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Reads a W3C `traceparent` header.
fn trace(header: &str) -> Option<Trace> {
    let header = header.trim().to_ascii_lowercase();
    let mut parts = header.split('-');
    let mut next = |length: usize| {
        let part = parts.next()?;
        (part.len() == length && part.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| part.to_owned())
    };
    next(2)?;
    let (trace_id, parent_span_id) = (next(32)?, next(16)?);
    next(2)?;
    parts.next().is_none().then_some(Trace {
        trace_id: Some(trace_id),
        parent_span_id: Some(parent_span_id),
        span_id: None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(request: http::request::Builder, options: &Options) -> RequestData {
        let parts = request.body(()).unwrap().into_parts().0;
        RequestData::read(&parts, &parts.uri, None, options, true)
    }

    fn body(kind: &str, bytes: &[u8]) -> (Option<Value>, Option<BodyOmitted>) {
        let request = http::Request::post("/").header("content-type", kind);
        let data = read(request, &Options::new().request_body(RequestBody::Small));
        if let Some(copy) = data.body() {
            copy.push(Some(bytes));
            copy.end();
        }
        let request = data.request();
        (request.body, request.body_omitted)
    }

    #[test]
    fn reads_the_request_with_the_allow_list() {
        let request = http::Request::builder()
            .method("DELETE")
            .uri("/orders/7?page=2&tag=a&tag=b%20c&q=a+b&empty#x")
            .header("host", "shop.example.com")
            .header("user-agent", "test")
            .header("accept", "a")
            .header("accept", "b")
            .header("cookie", "session=1")
            .header("authorization", "Bearer x")
            .header("x-api-key", "x")
            .header("traceparent", "00-0AF7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01");
        let data = read(request, &Options::new());
        let request = data.request();
        assert_eq!(request.method.as_deref(), Some("DELETE"));
        assert_eq!(request.url.as_deref(), Some("http://shop.example.com/orders/7"));
        assert_eq!(
            request.query,
            Some(json!({"page": "2", "tag": ["a", "b c"], "q": "a b", "empty": ""}))
        );
        assert_eq!(request.headers["User-Agent"], "test");
        assert_eq!(request.headers["Accept"], "a, b");
        assert!(
            ["Cookie", "Authorization", "X-Api-Key"]
                .iter()
                .all(|name| !request.headers.contains_key(*name))
        );
        assert_eq!(request.body_omitted, Some(BodyOmitted::Policy));
        let trace = data.trace.unwrap();
        assert_eq!(trace.trace_id.as_deref(), Some("0af7651916cd43dd8448eb211c80319c"));
        assert_eq!(trace.parent_span_id.as_deref(), Some("b7ad6b7169203331"));
    }

    #[test]
    fn the_app_can_allow_a_header() {
        let request = http::Request::get("/").header("x-shop-id", "7");
        let data = read(request, &Options::new().request_headers(["X-Shop-Id"]));
        assert_eq!(data.request().headers["X-Shop-Id"], "7");
    }

    #[test]
    fn an_http_2_request_has_a_full_address() {
        let request = http::Request::get("https://shop.example.com:8443/a?b");
        let url = read(request, &Options::new()).request().url;
        assert_eq!(url.as_deref(), Some("https://shop.example.com:8443/a"));
        let url = read(http::Request::get("/a"), &Options::new()).request().url;
        assert_eq!(url.as_deref(), Some("http://localhost/a"));
    }

    #[test]
    fn a_body_of_json_or_of_a_form() {
        assert_eq!(
            body("application/json; charset=utf-8", b"{\"a\":[1]}"),
            (Some(json!({"a": [1]})), None)
        );
        assert_eq!(body("application/vnd.api+json", b"[1]"), (Some(json!([1])), None));
        assert_eq!(body("application/json", b"{\"a\":"), (Some(json!("{\"a\":")), None));
        assert_eq!(body("application/json", b""), (None, None));
        assert_eq!(
            body("application/x-www-form-urlencoded", b"a=1&b=%C3%A9&c=%zz"),
            (Some(json!({"a": "1", "b": "\u{e9}", "c": "%zz"})), None)
        );
        assert_eq!(body("text/plain", b"a"), (None, None));
        assert_eq!(
            body("multipart/form-data; boundary=x", b"a"),
            (None, Some(BodyOmitted::Binary))
        );
        assert_eq!(
            body("application/json", &vec![b' '; SMALL_BODY + 1]),
            (None, Some(BodyOmitted::TooLarge))
        );
    }

    #[test]
    fn a_body_that_the_app_did_not_read() {
        let options = Options::new().request_body(RequestBody::Always);
        let request = || http::Request::post("/").header("content-type", "application/json");
        let data = read(request(), &options);
        data.body().unwrap().push(Some(b"{"));
        assert_eq!(data.request().body_omitted, Some(BodyOmitted::NotRead));
        data.body().unwrap().push(None);
        data.body().unwrap().end();
        assert_eq!(data.request().body_omitted, Some(BodyOmitted::NotRead));
        let large = read(request().header("content-length", "65537"), &options);
        assert!(large.body().is_none());
        assert_eq!(large.request().body_omitted, Some(BodyOmitted::TooLarge));
        let binary = http::Request::post("/")
            .header("content-type", "image/png")
            .header("content-length", "9");
        assert_eq!(read(binary, &options).request().body_omitted, Some(BodyOmitted::Binary));
    }

    #[test]
    fn a_wrong_traceparent_gives_no_trace() {
        for text in [
            "",
            "00-1-2-01",
            "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331",
            "zz-a-b-c",
        ] {
            assert_eq!(trace(text), None);
        }
    }

    #[test]
    fn a_method_has_only_letters() {
        assert_eq!(
            (method("get"), method("M-SEARCH"), method("1")),
            ("GET".into(), "MSEARCH".into(), "GET".into())
        );
    }
}
