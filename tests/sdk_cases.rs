//! The cases of the rules that only the SDKs have. `tests/fixtures/sdk-cases.json` is a copy of
//! `internal/scrub/testdata/sdk-cases.json` in the Go SDK. The long secrets have `\u` escapes in the file, so that a
//! scanner of secrets does not report them.

use mothtrap::Event;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Case {
    name: String,
    event: Value,
    expected: Value,
}

/// The value as the SDK sends it, with no time.
fn sent(event: &Event) -> Value {
    let mut event = serde_json::to_value(event).unwrap();
    event.as_object_mut().unwrap().remove("timestamp");
    event
}

#[test]
fn the_cases_of_the_sdks_pass() {
    let cases: Vec<Case> = serde_json::from_str(include_str!("fixtures/sdk-cases.json")).unwrap();
    assert!(cases.len() > 200, "the file has only {} cases", cases.len());
    let mut failures = Vec::new();
    for Case { name, event, expected } in &cases {
        let mut actual: Event = serde_json::from_value(event.clone()).unwrap();
        let expected: Event = serde_json::from_value(expected.clone()).unwrap();
        // The second time, the rules read their own result.
        for _ in 0..2 {
            mothtrap::__private::scrub(&mut actual);
            if sent(&actual) != sent(&expected) {
                failures.push(format!(
                    "{name}\n  input    {event}\n  expected {}\n  actual   {}",
                    sent(&expected),
                    sent(&actual)
                ));
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases fail:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

/// The file must not lose a field that the type `Event` does not know.
#[test]
fn an_event_has_each_field_of_the_file() {
    let cases: Vec<Case> = serde_json::from_str(include_str!("fixtures/sdk-cases.json")).unwrap();
    for Case { name, expected, .. } in cases {
        let event: Event = serde_json::from_value(expected.clone()).unwrap();
        let sent = sent(&event);
        let lost = lost_field(&expected, &sent, "");
        assert_eq!(lost, None, "{name}: {sent}");
    }
}

/// The path of a value that the second text does not have.
fn lost_field(expected: &Value, actual: &Value, path: &str) -> Option<String> {
    match (expected, actual) {
        (Value::Object(expected), Value::Object(actual)) => expected.iter().find_map(|(key, value)| {
            let path = format!("{path}/{key}");
            match actual.get(key) {
                Some(actual) => lost_field(value, actual, &path),
                None => Some(path),
            }
        }),
        (Value::Array(expected), Value::Array(actual)) if expected.len() == actual.len() => expected
            .iter()
            .zip(actual)
            .enumerate()
            .find_map(|(index, (expected, actual))| lost_field(expected, actual, &format!("{path}/{index}"))),
        _ => (expected != actual).then(|| path.to_owned()),
    }
}
