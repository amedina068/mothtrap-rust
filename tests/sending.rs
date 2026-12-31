//! The SDK against a small local HTTP server.

#![allow(clippy::unwrap_used, reason = "a test stops at the first failure")]

mod common;

use std::io::Read as _;
use std::thread;
use std::time::{Duration, Instant};

use common::{Answer, KEY, LONG, Lines, Server, one_at_a_time};
use mothtrap::{Guard, Level, Options, json};

fn send(text: &str) -> bool {
    let id = mothtrap::capture_message(text, Level::Error);
    assert!(mothtrap::flush(LONG));
    id.is_some()
}

#[test]
fn one_event_goes_out_in_a_batch() {
    let _one = one_at_a_time();
    let server = Server::start([]);
    // The SDK removes the last slash.
    let _guard = mothtrap::init(
        server
            .options()
            .url(server.url() + "/")
            .environment("test")
            .release("shop@1.2.3"),
    );
    let id = mothtrap::capture_message("The stock is low", Level::Warning).unwrap();
    assert!(mothtrap::flush(LONG));
    let requests = server.received();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(
        (request.method.as_str(), request.path.as_str()),
        ("POST", "/api/ingest/v1/batch")
    );
    let header = |name: &str| request.headers.get(name).map(String::as_str);
    assert_eq!(header("authorization"), Some(format!("Bearer {KEY}").as_str()));
    assert_eq!(header("content-type"), Some("application/json"));
    assert_eq!(header("mothtrap-protocol"), Some("1.4"));
    assert_eq!(
        header("user-agent"),
        Some(concat!("mothtrap.rust/", env!("CARGO_PKG_VERSION")))
    );
    let batch = request.json();
    assert_eq!(batch["sdk"]["name"], "mothtrap.rust");
    assert_eq!(batch["sdk"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        batch["sdk"]["packages"],
        json!([{"name": "cargo:mothtrap", "version": env!("CARGO_PKG_VERSION")}])
    );
    assert_eq!(batch["sdk"]["integrations"], json!(["panic"]));
    let item = &batch["items"][0];
    assert_eq!((&item["type"], &item["id"]), (&json!("event"), &json!(id.to_string())));
    let data = &item["data"];
    assert_eq!((&data["level"], &data["platform"]), (&json!("warning"), &json!("rust")));
    assert_eq!(data["message"], json!({"formatted": "The stock is low"}));
    assert_eq!(
        (&data["environment"], &data["release"]),
        (&json!("test"), &json!("shop@1.2.3"))
    );
    assert!(data.get("debug_meta").is_none() && data.get("fingerprint").is_none());
}

#[test]
fn a_large_body_goes_out_as_gzip() {
    let _one = one_at_a_time();
    let server = Server::start([]);
    let text = "x".repeat(5000);
    {
        let _guard = mothtrap::init(server.options());
        assert!(send(&text));
    }
    {
        let _guard = mothtrap::init(server.options().compress(false));
        assert!(send(&text));
    }
    let requests = server.received();
    assert_eq!(
        requests[0].headers.get("content-encoding").map(String::as_str),
        Some("gzip")
    );
    assert!(requests[0].body.len() < 2000);
    assert!(!requests[1].headers.contains_key("content-encoding"));
    assert_eq!(requests[0].messages(), [text.as_str()]);
    assert_eq!(requests[1].messages(), [text.as_str()]);
}

#[test]
fn a_batch_has_100_events_at_most() {
    let _one = one_at_a_time();
    // The first request keeps the worker busy, so the other events wait in the queue.
    let server = Server::start([Answer::accepted().after(Duration::from_millis(1500))]);
    let _guard = mothtrap::init(server.options());
    mothtrap::capture_message("first", Level::Info).unwrap();
    server.wait_for(1);
    for number in 0..150 {
        mothtrap::capture_message(number.to_string(), Level::Info).unwrap();
    }
    assert!(mothtrap::flush(LONG));
    let counts: Vec<_> = server.received().iter().map(|request| request.ids().len()).collect();
    assert_eq!(counts.iter().sum::<usize>(), 151);
    assert!(counts.iter().all(|count| *count <= 100), "{counts:?}");
}

#[test]
fn a_failed_send_has_a_retry_with_the_same_ids() {
    let _one = one_at_a_time();
    let server = Server::start([
        Answer::error(503, "cannot_store"),
        Answer::dropped(),
        Answer::error(500, "internal"),
    ]);
    let _guard = mothtrap::init(server.options());
    assert!(send("Retry me"));
    let requests = server.received();
    assert_eq!(requests.len(), 4);
    assert!(requests.iter().all(|request| request.ids() == requests[0].ids()));
}

#[test]
fn a_retry_waits_for_the_time_that_the_server_asks() {
    let _one = one_at_a_time();
    let server = Server::start([Answer::error(429, "rate_limited").header("Retry-After", "1")]);
    let _guard = mothtrap::init(server.options());
    assert!(send("Later"));
    let requests = server.received();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].at - requests[0].at >= Duration::from_secs(1));
}

#[test]
fn an_outage_starts_a_pause_and_the_first_send_after_it_is_a_probe() {
    let _one = one_at_a_time();
    let failures = (0..5).map(|_| Answer::error(503, "cannot_store"));
    let server = Server::start(failures);
    let lines = Lines::default();
    let options = server
        .options()
        .outage_pause(Duration::from_secs(1))
        .logger(lines.writer());
    let _guard = mothtrap::init(options);
    send("outage first");
    // One request and three retries.
    assert_eq!(server.received().len(), 4);
    let start = Instant::now();
    assert!(!send("outage paused"));
    // A slow computer can be here after the pause, and then this part proves nothing.
    if start.elapsed() < Duration::from_millis(500) {
        assert_eq!(server.received().len(), 4);
    }
    thread::sleep(Duration::from_millis(1100));
    send("outage probe");
    // The probe has no retry, and it starts a new pause.
    assert_eq!(server.received().len(), 5);
    thread::sleep(Duration::from_millis(1100));
    assert!(send("outage back 1"));
    assert!(send("outage back 2"));
    let messages: Vec<_> = server
        .received()
        .iter()
        .skip(4)
        .flat_map(common::Received::messages)
        .collect();
    assert_eq!(messages, ["outage probe", "outage back 1", "outage back 2"]);
    assert!(!lines.all().is_empty());
}

#[test]
fn a_redirect_gets_no_event_and_no_key() {
    let _one = one_at_a_time();
    let target = Server::start([]);
    let server = Server::start([Answer::html(307).header("Location", target.url() + "/api/ingest/v1/batch")]);
    let lines = Lines::default();
    let _guard = mothtrap::init(server.options().logger(lines.writer()));
    send("Redirect me");
    assert_eq!((server.received().len(), target.received().len()), (1, 0));
    assert!(
        lines.all()[0].contains("The SDK does not follow a redirect"),
        "{:?}",
        lines.all()
    );
    // The pause starts at once.
    assert!(!send("Paused"));
}

#[test]
fn a_refused_key_turns_the_sdk_off() {
    let _one = one_at_a_time();
    let server = Server::start([Answer::error(403, "key_disabled")]);
    let lines = Lines::default();
    let _guard = mothtrap::init(server.options().logger(lines.writer()));
    for _ in 0..3 {
        send("Disabled");
    }
    assert_eq!(server.received().len(), 1);
    assert_eq!(lines.all().len(), 1, "{:?}", lines.all());
    assert!(lines.all()[0].contains("key_disabled"));
}

#[test]
fn a_server_that_does_not_answer_does_not_stop_the_app() {
    let _one = one_at_a_time();
    let server = Server::start([Answer::accepted().after(LONG)]);
    let guard = mothtrap::init(server.options().shutdown_timeout(Duration::from_millis(300)));
    let start = Instant::now();
    assert!(mothtrap::capture_message("Slow", Level::Error).is_some());
    assert!(start.elapsed() < Duration::from_secs(5));
    server.wait_for(1);
    let start = Instant::now();
    assert!(!mothtrap::flush(Duration::from_millis(200)));
    assert!(start.elapsed() >= Duration::from_millis(200));
    drop(guard);
    // The time limit of the request is 5 seconds, and the guard does not wait for it.
    assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
}

#[test]
fn a_request_has_a_time_limit() {
    let _one = one_at_a_time();
    let server = Server::start([Answer::accepted().after(LONG)]);
    let lines = Lines::default();
    let options = server.options().timeout(Duration::from_millis(300)).max_retries(0);
    let _guard = mothtrap::init(options.logger(lines.writer()));
    let start = Instant::now();
    send("Slow");
    assert!(start.elapsed() < Duration::from_secs(30), "{:?}", start.elapsed());
    assert!(!lines.all().is_empty());
}

#[test]
fn a_full_queue_drops_the_new_events() {
    let _one = one_at_a_time();
    let server = Server::start([Answer::accepted().after(Duration::from_secs(2))]);
    let lines = Lines::default();
    let _guard = mothtrap::init(server.options().max_queue_size(3).debug(true).logger(lines.writer()));
    let start = Instant::now();
    let kept = (0..20)
        .filter(|number| mothtrap::capture_message(format!("Event {number}"), Level::Error).is_some())
        .count();
    let time = start.elapsed();
    assert!(mothtrap::flush(LONG));
    let sent: usize = server.received().iter().map(|request| request.ids().len()).sum();
    assert_eq!(kept, sent);
    if time < Duration::from_secs(1) {
        assert_eq!(kept, 3);
    }
    assert!(
        lines.all().iter().any(|line| line.contains("queue")),
        "{:?}",
        lines.all()
    );
}

#[test]
fn the_queue_has_a_limit_in_bytes() {
    let _one = one_at_a_time();
    let server = Server::start([Answer::accepted().after(Duration::from_secs(2))]);
    let _guard = mothtrap::init(server.options().max_queue_bytes(20_000));
    let start = Instant::now();
    let text = "x".repeat(8000);
    let kept = (0..10)
        .filter(|_| mothtrap::capture_message(text.as_str(), Level::Error).is_some())
        .count();
    if start.elapsed() < Duration::from_secs(1) {
        assert_eq!(kept, 2);
    }
    assert!(mothtrap::flush(LONG));
}

#[test]
fn the_drop_of_the_guard_sends_the_events() {
    let _one = one_at_a_time();
    let server = Server::start([]);
    {
        let _guard = mothtrap::init(server.options().shutdown_timeout(LONG));
        for number in 0..5 {
            mothtrap::capture_message(format!("Event {number}"), Level::Error);
        }
    }
    let sent: usize = server.received().iter().map(|request| request.ids().len()).sum();
    assert_eq!(sent, 5);
    assert!(mothtrap::capture_message("After the guard", Level::Error).is_none());
}

/// Options whose events take a time to prepare, as the first stack trace of a large program does.
fn slow_to_prepare(server: &Server, time: Duration) -> Options {
    server.options().before_send(move |event| {
        thread::sleep(time);
        Some(event)
    })
}

/// Captures one event. Returns the time that the end of the SDK takes.
fn time_of_the_end(options: Options, end: impl FnOnce(Guard)) -> Duration {
    let guard = mothtrap::init(options);
    assert!(mothtrap::capture_message("Last", Level::Error).is_some());
    let start = Instant::now();
    end(guard);
    start.elapsed()
}

#[test]
fn the_guard_waits_more_while_the_sdk_prepares_the_event() {
    let _one = one_at_a_time();
    let server = Server::start([Answer::accepted().after(Duration::from_secs(1))]);
    let lines = Lines::default();
    let options = slow_to_prepare(&server, Duration::from_millis(2500)).logger(lines.writer());
    // The event is ready after 2.5 seconds, and the answer comes 1 second later.
    time_of_the_end(options, drop);
    assert_eq!(server.received().len(), 1);
    // The SDK writes a line when it stops before the answer.
    assert!(lines.all().is_empty(), "{:?}", lines.all());
}

#[test]
fn the_guard_waits_2_seconds_for_a_server_that_does_not_answer() {
    let _one = one_at_a_time();
    let server = Server::start([Answer::accepted().after(LONG)]);
    let time = time_of_the_end(server.options(), drop);
    assert!(time >= Duration::from_secs(2), "{time:?}");
    assert!(time < Duration::from_secs(4), "{time:?}");
}

#[test]
fn the_guard_waits_5_seconds_at_most() {
    let _one = one_at_a_time();
    let server = Server::start([]);
    let time = time_of_the_end(slow_to_prepare(&server, Duration::from_secs(9)), drop);
    assert!(time >= Duration::from_secs(5), "{time:?}");
    assert!(time < Duration::from_secs(8), "{time:?}");
}

#[test]
fn a_time_of_the_app_is_exact() {
    let _one = one_at_a_time();
    let server = Server::start([]);
    let short = Duration::from_millis(200);
    let options = |timeout| slow_to_prepare(&server, Duration::from_secs(3)).shutdown_timeout(timeout);
    let no_wait = time_of_the_end(options(Duration::ZERO), drop);
    let close = time_of_the_end(options(LONG), |_guard| {
        assert!(!mothtrap::close(short));
    });
    let flush = time_of_the_end(options(Duration::ZERO), |_guard| {
        assert!(!mothtrap::flush(short));
    });
    assert!(no_wait < Duration::from_secs(2), "{no_wait:?}");
    for time in [close, flush] {
        assert!(time >= short && time < Duration::from_secs(2), "{time:?}");
    }
}

/// The key must not go to a log, also when a request fails.
#[test]
fn the_key_never_shows() {
    let _one = one_at_a_time();
    let lines = Lines::default();
    let refused = Server::start([
        Answer::dropped(),
        Answer::error(500, KEY),
        Answer::html(502).body(KEY),
        Answer::error(401, KEY).header("Retry-After", KEY),
    ]);
    let options = refused.options().debug(true).logger(lines.writer());
    assert!(!format!("{options:?}").contains("0123456789abcdef"), "{options:?}");
    let guard = mothtrap::init(options.max_retry_wait(Duration::from_millis(1)));
    assert!(!format!("{guard:?}").contains("0123456789abcdef"));
    send(&format!("The key is {KEY}"));
    drop(guard);
    for url in [
        "http://127.0.0.1:1",
        "https://127.0.0.1:1",
        "ftp://127.0.0.1",
        "not a url",
    ] {
        let _guard = mothtrap::init(
            refused
                .options()
                .url(url)
                .debug(true)
                .max_retries(0)
                .logger(lines.writer()),
        );
        send("No server");
    }
    let secret = format!("{KEY} {KEY}");
    let _guard = mothtrap::init(refused.options().key(secret).debug(true).logger(lines.writer()));
    send("A wrong key");
    let lines = lines.all();
    assert!(lines.len() > 5, "{lines:?}");
    assert!(!lines.iter().any(|line| line.contains("0123456789abcdef")), "{lines:?}");
    let sent = refused.received();
    assert!(sent.iter().all(|request| !request.json().to_string().contains(KEY)));
}

#[test]
fn the_sdk_with_no_key_sends_nothing() {
    let _one = one_at_a_time();
    let lines = Lines::default();
    let _guard = mothtrap::init(Options::new().url("").key("").logger(lines.writer()));
    assert!(!send("Nothing"));
    assert_eq!(lines.all().len(), 1, "{:?}", lines.all());
}

#[test]
fn an_answer_that_is_too_large_is_not_from_mothtrap() {
    let _one = one_at_a_time();
    let mut body = String::from(r#"{"items": [], "text": ""#);
    std::io::repeat(b'x').take(200_000).read_to_string(&mut body).unwrap();
    let server = Server::start([Answer::accepted().body(body + "\"}")]);
    let _guard = mothtrap::init(server.options());
    send("Large");
    assert!(!send("Paused"));
    assert_eq!(server.received().len(), 1);
}
