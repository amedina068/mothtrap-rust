//! `capture_anyhow`. It runs itself again to turn the backtraces on.

#![cfg(feature = "anyhow")]
#![allow(clippy::unwrap_used, reason = "a test stops at the first failure")]

mod common;

use std::process::Command;

use anyhow::Context as _;
use common::{in_memory, one_at_a_time, sent};

#[inline(never)]
fn load() -> anyhow::Result<i32> {
    "a".parse().context("The app cannot read the number")
}

#[test]
fn an_error_has_its_sources() {
    let _one = one_at_a_time();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let error = load().unwrap_err();
    mothtrap::capture_anyhow(&error).unwrap();
    let event = sent(&transport).remove(0);
    let messages: Vec<_> = event
        .exceptions
        .iter()
        .filter_map(|error| error.message.as_deref())
        .collect();
    assert_eq!(
        messages,
        ["The app cannot read the number", "invalid digit found in string"]
    );
    assert_eq!(event.exceptions[1].kind.as_deref(), Some("ParseIntError"));
    let function = event.exceptions[0].frames[0].function.as_deref().unwrap();
    let expected = if std::env::var_os("RUST_BACKTRACE").is_some_and(|value| value == "1") {
        "load"
    } else {
        "an_error_has_its_sources"
    };
    assert_eq!(function, expected);
    assert!(event.exceptions[0].frames[0].line.is_some());
}

#[test]
fn an_error_brings_its_backtrace() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "an_error_has_its_sources"])
        .env("RUST_BACKTRACE", "1")
        .env_remove("RUST_LIB_BACKTRACE")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
}
