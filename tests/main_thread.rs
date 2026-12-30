//! The end of a process: a panic of the `main` thread, and `std::process::exit`.
//!
//! This file has its own `main`, because the test harness runs each test in another thread. It runs itself again as the
//! app.

#![allow(
    clippy::unwrap_used,
    clippy::exit,
    clippy::print_stdout,
    reason = "this is a program for tests"
)]

mod common;

use std::process::{Command, Output};

use common::{LONG, Server};
use mothtrap::{Level, Options, json};

fn app(name: &str) {
    let options = Options::new().shutdown_timeout(LONG);
    match name {
        "panic" => {
            let _guard = mothtrap::init(options);
            panic!("a panic of the main thread");
        }
        "return" => {
            let _guard = mothtrap::init(options);
            mothtrap::capture_message("return", Level::Error);
        }
        "close" => {
            let _guard = mothtrap::init(options);
            mothtrap::capture_message("close", Level::Error);
            mothtrap::close(LONG);
            std::process::exit(3);
        }
        "variables" => {
            let _guard = mothtrap::init(options);
            mothtrap::capture_message("variables", Level::Error);
        }
        "off" => {
            let _guard = mothtrap::init(options);
            assert!(mothtrap::capture_message("off", Level::Error).is_none());
        }
        _ => unreachable!("{name}"),
    }
}

fn run(name: &str, server: &Server, variables: &[(&str, &str)]) -> Output {
    let mut command = Command::new(std::env::current_exe().unwrap());
    for name in ["ENVIRONMENT", "RELEASE", "ENABLED", "DEBUG"] {
        command.env_remove(format!("MOTHTRAP_{name}"));
    }
    command
        .env("MOTHTRAP_TEST_APP", name)
        .env("MOTHTRAP_URL", server.url())
        .env("MOTHTRAP_KEY", common::KEY)
        .envs(variables.iter().copied())
        .output()
        .unwrap()
}

fn main() {
    if let Ok(name) = std::env::var("MOTHTRAP_TEST_APP") {
        return app(&name);
    }

    let server = Server::start([]);
    let output = run("panic", &server, &[]);
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(101), "{error}");
    assert!(
        error.contains("a panic of the main thread"),
        "the hook of Rust runs: {error}"
    );
    let data = server.received()[0].json()["items"][0]["data"].take();
    assert_eq!(
        (&data["level"], &data["exceptions"][0]["type"]),
        (&json!("fatal"), &json!("panic"))
    );
    println!("a panic of the main thread ... ok");

    let server = Server::start([]);
    assert!(run("return", &server, &[]).status.success());
    assert_eq!(server.received()[0].messages(), ["return"]);
    println!("the end of main ... ok");

    let server = Server::start([]);
    assert_eq!(run("close", &server, &[]).status.code(), Some(3));
    assert_eq!(server.received()[0].messages(), ["close"]);
    println!("close before an exit ... ok");

    let server = Server::start([]);
    let variables = [("MOTHTRAP_ENVIRONMENT", "staging"), ("MOTHTRAP_RELEASE", "shop@7")];
    run("variables", &server, &variables);
    let data = server.received()[0].json()["items"][0]["data"].take();
    assert_eq!(
        (&data["environment"], &data["release"]),
        (&json!("staging"), &json!("shop@7"))
    );
    println!("the variables of the environment ... ok");

    let server = Server::start([]);
    let output = run(
        "off",
        &server,
        &[("MOTHTRAP_ENABLED", "false"), ("MOTHTRAP_DEBUG", "1")],
    );
    assert!(output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("[mothtrap] The SDK did not send 1 event."), "{error}");
    assert!(server.received().is_empty());
    println!("MOTHTRAP_ENABLED ... ok");
}
