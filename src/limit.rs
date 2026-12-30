//! Applies the limits of the protocol to an event (`PROTOCOL.md`, sections 9 and 10).

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::event::{BodyOmitted, Event, Exception, Frame, Request, User, limits};
use crate::time;
use crate::value::{self, DEPTH, KEY, KEYS, SHORT_DEPTH, shorten};

/// The maximum size of an event as JSON.
const MAX_EVENT: usize = 1024 * 1024;
/// The frames of one stack, and the source lines on each side of a line.
const FRAMES: usize = 250;
const LINES: usize = 5;
/// The breadcrumbs that stay when the event is too large.
const LAST_BREADCRUMBS: usize = 10;

/// Cuts each field to its limit. With `margin`, a text keeps the margin for the scrubber.
pub(crate) fn limit(event: &mut Event, margin: usize) {
    let set = |text: &mut Option<String>, limit: usize| optional(text, limit, margin);
    set(&mut event.logger, limits::LOGGER);
    set(&mut event.transaction, limits::TRANSACTION);
    set(&mut event.server_name, limits::SERVER_NAME);
    set(&mut event.release, limits::RELEASE);
    set(&mut event.dist, limits::DIST);
    set(&mut event.environment, limits::ENVIRONMENT);
    if !time::is_valid(&event.timestamp) {
        event.timestamp = time::now();
    }
    if !is_platform(&event.platform) {
        "rust".clone_into(&mut event.platform);
    }
    if let Some(message) = &mut event.message {
        shorten(&mut message.formatted, limits::MESSAGE, margin);
        set(&mut message.template, limits::MESSAGE);
        let mut params = Value::Array(std::mem::take(&mut message.params));
        value::limit(&mut params, SHORT_DEPTH + 1, margin);
        if let Value::Array(params) = params {
            message.params = params;
        }
    }
    event
        .exceptions
        .retain(|item| item.kind.is_some() || item.message.is_some());
    event
        .exceptions
        .splice(limits::EXCEPTIONS.min(event.exceptions.len()).., []);
    for exception in &mut event.exceptions {
        limit_exception(exception, margin);
    }
    if event.exceptions.is_empty() && event.message.is_none() {
        event.message = Some(crate::Message::new("(no message)"));
    }
    if let Some(stacktrace) = &mut event.stacktrace {
        limit_frames(&mut stacktrace.frames, margin);
    }
    let excess = event.breadcrumbs.len().saturating_sub(limits::BREADCRUMBS);
    event.breadcrumbs.drain(..excess);
    for breadcrumb in &mut event.breadcrumbs {
        if !time::is_valid(&breadcrumb.timestamp) {
            breadcrumb.timestamp.clone_from(&event.timestamp);
        }
        optional(&mut breadcrumb.category, limits::CATEGORY, margin);
        optional(&mut breadcrumb.message, limits::MESSAGE, margin);
        value::limit_object(&mut breadcrumb.data, SHORT_DEPTH + 1, margin);
    }
    if let Some(user) = &mut event.user {
        limit_user(user, margin);
    }
    event.user = event.user.take().filter(|user| !user.is_empty());
    if let Some(request) = &mut event.request {
        limit_request(request, margin);
    }
    if let Some(trace) = &mut event.trace {
        let ids = [
            (&mut trace.trace_id, 32),
            (&mut trace.span_id, 16),
            (&mut trace.parent_span_id, 16),
        ];
        for (id, length) in ids {
            *id = id.take().filter(|id| is_hex(id, length));
        }
    }
    event.trace = event.trace.take().filter(|trace| *trace != crate::Trace::default());
    // The protocol takes only objects here.
    for context in event.contexts.values_mut().filter(|context| !context.is_object()) {
        *context = Map::from_iter([("value".to_owned(), context.take())]).into();
    }
    value::limit_object(&mut event.contexts, DEPTH, margin);
    // A note about more keys is a text, and the protocol takes only objects.
    event.contexts.retain(|_, context| context.is_object());
    value::limit_object(&mut event.extra, DEPTH, margin);
    let tags = std::mem::take(&mut event.tags).into_iter();
    event.tags = tags
        .filter(|(key, _)| !key.is_empty() && key.chars().nth(limits::TAG_KEY).is_none())
        .take(limits::TAGS)
        .map(|(key, mut text)| {
            shorten(&mut text, limits::TAG_VALUE, margin);
            (key, text)
        })
        .collect();
    event.fingerprint.splice(KEYS.min(event.fingerprint.len()).., []);
    for part in &mut event.fingerprint {
        shorten(part, limits::FINGERPRINT, 0);
    }
}

/// Cuts a text. An empty text goes away.
fn optional(text: &mut Option<String>, limit: usize, margin: usize) {
    if let Some(text) = text {
        shorten(text, limit, margin);
    }
    if text.as_ref().is_some_and(String::is_empty) {
        *text = None;
    }
}

fn limit_exception(exception: &mut Exception, margin: usize) {
    optional(&mut exception.kind, limits::TYPE, margin);
    optional(&mut exception.module, limits::MODULE, margin);
    if let Some(message) = &mut exception.message {
        shorten(message, limits::MESSAGE, margin);
    }
    if exception.kind.is_none() && exception.message.is_none() {
        exception.kind = Some("Error".to_owned());
    }
    if let Some(mechanism) = &mut exception.mechanism {
        shorten(&mut mechanism.kind, limits::MECHANISM, margin);
        optional(&mut mechanism.source, limits::MECHANISM, margin);
        value::limit_object(&mut mechanism.data, SHORT_DEPTH + 1, margin);
    }
    limit_frames(&mut exception.frames, margin);
}

fn limit_frames(frames: &mut Vec<Frame>, margin: usize) {
    frames.splice(FRAMES.min(frames.len()).., []);
    for frame in frames {
        optional(&mut frame.function, limits::FUNCTION, margin);
        optional(&mut frame.module, limits::MODULE, margin);
        optional(&mut frame.file, limits::PATH, margin);
        optional(&mut frame.abs_path, limits::PATH, margin);
        frame.line = frame.line.filter(|line| *line > 0);
        frame.column = frame.column.filter(|column| *column > 0);
        value::limit_object(&mut frame.vars, SHORT_DEPTH + 1, margin);
        if let Some(context) = &mut frame.context {
            let excess = context.pre.len().saturating_sub(LINES);
            context.pre.drain(..excess);
            context.post.splice(LINES.min(context.post.len()).., []);
            let lines = context.pre.iter_mut().chain(&mut context.post);
            for line in lines.chain([&mut context.line]) {
                shorten(line, limits::LINE, margin);
            }
        }
    }
}

fn limit_user(user: &mut User, margin: usize) {
    optional(&mut user.id, limits::USER_ID, margin);
    optional(&mut user.email, limits::USER_EMAIL, margin);
    optional(&mut user.username, limits::USERNAME, margin);
    optional(&mut user.name, limits::USER_NAME, margin);
    // A part of an address is another address.
    let is_short = |address: &String| !address.is_empty() && address.len() <= limits::IP_ADDRESS;
    user.ip_address = user.ip_address.take().filter(is_short);
    value::limit_object(&mut user.data, SHORT_DEPTH + 1, margin);
}

fn limit_request(request: &mut Request, margin: usize) {
    let is_method =
        |method: &String| (1..=16).contains(&method.len()) && method.bytes().all(|byte| byte.is_ascii_uppercase());
    request.method = request.method.take().filter(is_method);
    optional(&mut request.url, limits::URL, margin);
    match &mut request.query {
        Some(Value::String(query)) => shorten(query, limits::QUERY, margin),
        Some(query @ Value::Object(_)) => value::limit(query, SHORT_DEPTH, margin),
        _ => request.query = None,
    }
    for texts in [&mut request.headers, &mut request.cookies, &mut request.env] {
        limit_texts(texts, margin);
    }
    match &mut request.body {
        Some(body @ (Value::String(_) | Value::Array(_) | Value::Object(_))) => value::limit(body, DEPTH, margin),
        // The protocol has no number and no `null` as a body.
        Some(Value::Null) | None => request.body = None,
        Some(body) => *body = body.to_string().into(),
    }
}

fn limit_texts(texts: &mut BTreeMap<String, String>, margin: usize) {
    if texts.len() > KEYS || texts.keys().any(|key| key.chars().nth(KEY).is_some()) {
        let old = std::mem::take(texts).into_iter().take(KEYS);
        *texts = old.map(|(key, text)| (value::cut(key, KEY), text)).collect();
    }
    for text in texts.values_mut() {
        shorten(text, limits::HEADER, margin);
    }
}

fn is_platform(name: &str) -> bool {
    let is_letter = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte);
    (1..=32).contains(&name.len()) && name.bytes().all(is_letter)
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The JSON of an event of 1 MiB or less. It removes the least useful data first. `None` when the rest is too large.
pub(crate) fn fit(event: &mut Event) -> Option<Vec<u8>> {
    let steps: [fn(&mut Event); 6] = [
        |_| {},
        |event| event.frames_mut().for_each(|frame| frame.vars.clear()),
        drop_body,
        |event| {
            let excess = event.breadcrumbs.len().saturating_sub(LAST_BREADCRUMBS);
            event.breadcrumbs.drain(..excess);
        },
        |event| {
            if !event.extra.is_empty() {
                let note = "The SDK removed extra because the event was larger than 1 MiB.";
                event.extra = Map::from_iter([("_mothtrap".to_owned(), note.into())]);
            }
        },
        |event| event.frames_mut().for_each(|frame| frame.context = None),
    ];
    steps.into_iter().find_map(|step| {
        step(event);
        let json = serde_json::to_vec(event).ok()?;
        (json.len() <= MAX_EVENT).then_some(json)
    })
}

fn drop_body(event: &mut Event) {
    if let Some(request) = &mut event.request
        && request.body.take().is_some()
    {
        request.body_omitted = Some(BodyOmitted::TooLarge);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{Breadcrumb, Level, SourceContext};

    fn from(value: Value) -> Event {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn each_text_has_its_limit() {
        let long = "x".repeat(20_000);
        let pre = [&long, "1", "2", "3", "4", "5"];
        let mut event = from(json!({
            "logger": long, "transaction": long, "server_name": long, "release": long, "dist": long,
            "environment": long, "platform": "Rust!", "timestamp": "now",
            "message": {"formatted": long, "template": long, "params": [long]},
            "exceptions": [{"type": long, "message": long, "module": long,
                "mechanism": {"type": long, "source": long, "data": {"a": long}},
                "frames": [{"function": long, "module": long, "file": long, "abs_path": long, "line": 0, "column": 0,
                    "context": {"pre": pre, "line": long,
                        "post": vec!["a"; 9]}}]}],
            "user": {"id": long, "email": long, "username": long, "name": long, "ip_address": long},
            "request": {"method": "get", "url": long, "query": long, "headers": {"A": long}, "body": long},
            "tags": {"a": long, "": "x", "k".repeat(65): "x"},
            "fingerprint": [long],
            "trace": {"trace_id": "x", "span_id": "0123456789abcdef"},
            "extra": {"a": long},
        }));
        limit(&mut event, 0);
        let length = |text: &Option<String>| text.as_ref().map_or(0, |text| text.chars().count());
        assert_eq!(
            (
                length(&event.logger),
                length(&event.transaction),
                length(&event.release)
            ),
            (64, 200, 200)
        );
        assert_eq!(
            (
                length(&event.server_name),
                length(&event.dist),
                length(&event.environment)
            ),
            (256, 64, 64)
        );
        assert_eq!(event.platform, "rust");
        assert!(time::is_valid(&event.timestamp));
        assert_eq!(event.message.as_ref().unwrap().formatted.len(), 8192);
        let exception = &event.exceptions[0];
        assert_eq!(
            (
                length(&exception.kind),
                length(&exception.message),
                length(&exception.module)
            ),
            (256, 8192, 256)
        );
        let frame = &exception.frames[0];
        assert_eq!(
            (length(&frame.function), length(&frame.file), frame.line, frame.column),
            (1024, 1024, None, None)
        );
        let context = frame.context.as_ref().unwrap();
        assert_eq!(
            (context.pre.len(), context.line.len(), context.post.len()),
            (5, 1024, 5)
        );
        let user = event.user.as_ref().unwrap();
        assert_eq!(
            (length(&user.id), length(&user.email), length(&user.username)),
            (128, 256, 128)
        );
        assert_eq!(user.ip_address, None);
        let request = event.request.as_ref().unwrap();
        assert_eq!(
            (&request.method, length(&request.url), request.headers["A"].len()),
            (&None, 2048, 1024)
        );
        assert_eq!(request.body.as_ref().unwrap().as_str().unwrap().len(), 1024);
        assert_eq!(
            event
                .tags
                .into_iter()
                .map(|(key, text)| (key, text.len()))
                .collect::<Vec<_>>(),
            [("a".into(), 200)]
        );
        assert_eq!(event.fingerprint[0].len(), 200);
        let trace = event.trace.unwrap();
        assert_eq!(
            (trace.trace_id, trace.span_id.as_deref()),
            (None, Some("0123456789abcdef"))
        );
    }

    #[test]
    fn an_event_always_has_a_message_or_an_exception() {
        let mut event = from(json!({"exceptions": [{}], "user": {}, "trace": {}, "release": ""}));
        limit(&mut event, 0);
        assert_eq!(event.message.unwrap().formatted, "(no message)");
        assert!(event.exceptions.is_empty() && event.user.is_none() && event.trace.is_none());
        assert_eq!(event.release, None);
    }

    #[test]
    fn the_lists_have_their_limits() {
        let mut event = Event::with_message("a", Level::Error);
        event.exceptions = vec![Exception::new("E", "m"); 20];
        event.exceptions[0].frames = vec![Frame::default(); 300];
        event.breadcrumbs = (0..150).map(|index| Breadcrumb::new(index.to_string())).collect();
        event.contexts = (0..150)
            .map(|index| (format!("c{index:03}"), json!({"a": 1})))
            .collect();
        event.contexts.insert("a".into(), json!(7));
        limit(&mut event, 0);
        assert_eq!((event.exceptions.len(), event.exceptions[0].frames.len()), (10, 250));
        assert_eq!(
            (event.breadcrumbs.len(), event.breadcrumbs[0].message.as_deref()),
            (100, Some("50"))
        );
        assert_eq!(
            (event.contexts.len(), &event.contexts["a"]),
            (100, &json!({"value": 7}))
        );
    }

    #[test]
    fn an_event_that_is_too_large_loses_the_least_useful_data_first() {
        let lines = |size: usize| SourceContext {
            line: "l".repeat(size),
            ..SourceContext::default()
        };
        let event = || {
            let mut event = Event::with_message("a", Level::Error);
            event.exceptions = vec![Exception::new("E", "m")];
            event.exceptions[0].frames = vec![Frame::default()];
            event.exceptions[0].frames[0].context = Some(lines(10));
            event.exceptions[0].frames[0].vars.insert("a".into(), json!("v"));
            event.request = Some(Request::default());
            event.request.as_mut().unwrap().body = Some(json!("body"));
            event.breadcrumbs = vec![Breadcrumb::new("b"); 50];
            event.extra.insert("a".into(), json!("e"));
            event
        };
        let large = "x".repeat(MAX_EVENT);
        let mut small = event();
        assert!(fit(&mut small).is_some());
        assert_eq!(small, {
            let mut other = event();
            other.timestamp.clone_from(&small.timestamp);
            other.breadcrumbs.clone_from(&small.breadcrumbs);
            other
        });
        let mut vars = event();
        vars.exceptions[0].frames[0].vars.insert("a".into(), json!(large));
        fit(&mut vars).unwrap();
        assert!(vars.exceptions[0].frames[0].vars.is_empty() && vars.request.unwrap().body.is_some());
        let mut body = event();
        body.request.as_mut().unwrap().body = Some(json!(large));
        fit(&mut body).unwrap();
        assert_eq!(body.request.unwrap().body_omitted, Some(BodyOmitted::TooLarge));
        assert_eq!(body.breadcrumbs.len(), 50);
        let mut extra = event();
        extra.extra.insert("a".into(), json!(large));
        fit(&mut extra).unwrap();
        assert_eq!((extra.breadcrumbs.len(), extra.extra.len()), (10, 1));
        assert!(extra.extra["_mothtrap"].as_str().unwrap().contains("1 MiB"));
        assert!(extra.exceptions[0].frames[0].context.is_some());
        let mut context = event();
        context.exceptions[0].frames[0].context = Some(lines(MAX_EVENT));
        fit(&mut context).unwrap();
        assert_eq!(context.exceptions[0].frames[0].context, None);
        let mut message = event();
        message.message = Some(crate::Message::new(large));
        assert_eq!(fit(&mut message), None);
    }
}
