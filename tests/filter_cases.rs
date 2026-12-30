//! The 404 cases that the server and the SDKs share. `tests/fixtures/filter-cases.json` is a copy of the file of
//! the server.

use std::sync::LazyLock;

use mothtrap::Event;
use regex::{Captures, Regex};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Case {
    name: String,
    place: String,
    input: Value,
    expected: Value,
    /// The template of the route of the request.
    route: Option<String>,
    /// The switch "Hide email addresses" of a project of the server.
    #[serde(default)]
    hide_emails: bool,
}

fn cases() -> Vec<Case> {
    let cases: Vec<Case> = serde_json::from_str(include_str!("fixtures/filter-cases.json")).unwrap();
    assert_eq!(cases.len(), 404, "the shared file has another number of cases");
    cases
}

/// An event with the value in its place, and the path of the value.
fn place(case: &Case) -> (Event, String) {
    let value = &case.input;
    let time = "2026-12-24T10:39:59.000000Z";
    let transaction = case.route.as_ref().map(|route| format!("GET {route}"));
    let (event, path) = match case.place.as_str() {
        "context" => (json!({"contexts": {"app": value}}), "/contexts/app"),
        "breadcrumb" => (
            json!({"breadcrumbs": [{"timestamp": time, "type": "http", "data": value}]}),
            "/breadcrumbs/0/data",
        ),
        "breadcrumb.category" => (
            json!({"breadcrumbs": [{"timestamp": time, "category": value}]}),
            "/breadcrumbs/0/category",
        ),
        "frame_vars" => (
            json!({"exceptions": [{"type": "E", "frames": [{"file": "a.rs", "line": 1, "vars": value}]}]}),
            "/exceptions/0/frames/0/vars",
        ),
        "exception.type" => (json!({"exceptions": [{"type": value}]}), "/exceptions/0/type"),
        "request.query" => (json!({"request": {"query": value}}), "/request/query"),
        "request.headers" => (json!({"request": {"headers": value}}), "/request/headers"),
        "request.data" => (json!({"request": {"body": value}}), "/request/body"),
        "url" => (
            json!({"request": {"url": value}, "transaction": transaction}),
            "/request/url",
        ),
        "message" => (json!({"message": {"formatted": value}}), "/message/formatted"),
        "user.data" => (json!({"user": {"id": "1", "data": value}}), "/user/data"),
        name @ ("extra" | "tags" | "transaction" | "logger" | "server_name") => {
            (json!({ name: value }), &*format!("/{name}").leak())
        }
        other => panic!("the test does not know the place {other}"),
    };
    (serde_json::from_value(event).unwrap(), path.to_owned())
}

/// The value after the rules. A field that is not there is an empty object.
fn run(case: &Case, scrub: impl Fn(&mut Event)) -> Value {
    let (mut event, path) = place(case);
    scrub(&mut event);
    let event = serde_json::to_value(event).unwrap();
    event.pointer(&path).cloned().unwrap_or_else(|| json!({}))
}

fn check(cases: impl Iterator<Item = (String, Value, Value)>) -> usize {
    let mut count = 0;
    let mut failures = Vec::new();
    for (name, actual, expected) in cases {
        count += 1;
        if actual != expected {
            failures.push(format!("{name}\n  expected {expected}\n  actual   {actual}"));
        }
    }
    let failed = failures.len();
    assert!(
        failures.is_empty(),
        "{failed} of {count} cases:\n{}",
        failures.join("\n")
    );
    count
}

#[test]
fn each_case_has_the_result_of_the_server() {
    let count = check(cases().iter().map(|case| {
        let actual = run(case, |event| {
            mothtrap::__private::scrub_as_the_server(event, case.hide_emails);
        });
        (format!("{}: {}", case.place, case.name), actual, case.expected.clone())
    }));
    assert_eq!(count, 404);
}

/// The places where the SDK keeps an email address: the user, a name that the app gives, a header, and the fields of
/// a body.
const EMAIL_PLACES: [&str; 7] = [
    "user.data",
    "logger",
    "server_name",
    "exception.type",
    "breadcrumb.category",
    "request.headers",
    "request.data",
];

/// The cases that have another result in the SDK, because the SDK has a maximum length for a text (1,024 characters)
/// and for a key (200 characters). The test looks at the start of the text.
const LIMITS: [&str; 2] = [
    "JSON text: a name that tells about a secret and holds none",
    "the value of a very long secret name is a secret",
];

/// The result of the server after the rule that only the SDK has: an email address does not go out.
fn without_emails(value: &Value) -> Value {
    static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(^|[^\w.%+\-])[\w.%+\-]+(?:@|%40)[a-z0-9\-]+(?:\.[a-z0-9\-]+)*\.[a-z]{2,}").unwrap()
    });
    match value {
        Value::String(text) => EMAIL
            .replace_all(text, |found: &Captures<'_>| format!("{}[Filtered]", &found[1]))
            .into(),
        Value::Array(items) => items.iter().map(without_emails).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| (key.clone(), without_emails(value)))
            .collect(),
        other => other.clone(),
    }
}

#[test]
fn the_default_rules_of_the_sdk_find_the_same_secrets() {
    let count = check(cases().iter().filter(|case| !case.hide_emails).map(|case| {
        let is_field = !(case.place == "request.data" && case.input.is_string());
        let expected = if EMAIL_PLACES.contains(&case.place.as_str()) && is_field {
            case.expected.clone()
        } else {
            without_emails(&case.expected)
        };
        let actual = run(case, mothtrap::__private::scrub);
        if case.place == "extra" && LIMITS.contains(&case.name.as_str()) {
            let (actual, expected) = (actual.to_string(), expected.to_string());
            let same = actual.chars().zip(expected.chars()).take_while(|(a, b)| a == b).count();
            assert!(actual.contains("...") && same > 190, "{}: {actual}", case.name);
            return (case.name.clone(), Value::Null, Value::Null);
        }
        (format!("{}: {}", case.place, case.name), actual, expected)
    }));
    assert_eq!(count, 383);
}
