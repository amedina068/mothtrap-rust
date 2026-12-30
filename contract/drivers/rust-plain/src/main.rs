//! The `rust-plain` driver of the contract suite.
//!
//! The runner gives the name of the scenario as the last argument. The driver prints one JSON line at the end. The
//! README of the contract suite in mothtrap-protocol describes what each scenario does.

mod helper;
mod web;

use std::error::Error;
use std::fmt;
use std::process::{Command, ExitCode, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use mothtrap::{Guard, Level, Options, RequestBody, User, Value, json};
use tokio::sync::Barrier;
use tracing_subscriber::layer::SubscriberExt as _;

const FLUSH: Duration = Duration::from_secs(30);

/// An error with a source.
#[derive(Debug)]
pub struct Failure {
    text: String,
    source: Option<Box<Failure>>,
}

impl Failure {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            source: None,
        }
    }

    /// Makes a chain. The first text is the newest error.
    fn chain(texts: &[&str]) -> Self {
        let mut failure = None;
        for text in texts.iter().rev() {
            failure = Some(Self {
                text: (*text).to_owned(),
                source: failure.map(Box::new),
            });
        }
        failure.unwrap()
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl Error for Failure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source.as_deref().map(|source| source as _)
    }
}

fn env(name: &str) -> String {
    std::env::var(format!("MOTHTRAP_{name}")).unwrap_or_default()
}

fn options() -> Options {
    let options = Options::new().url(env("URL")).key(env("SERVER_KEY"));
    if env("OUTAGE_PAUSE_MS").is_empty() {
        options
    } else {
        options.outage_pause(outage_pause())
    }
}

/// The length of the outage pause. The runner makes it short.
fn outage_pause() -> Duration {
    Duration::from_millis(env("OUTAGE_PAUSE_MS").parse().unwrap_or(60_000))
}

fn start() -> Guard {
    mothtrap::init(options())
}

/// Starts the SDK with no log lines, for a scenario with a server that fails.
fn start_quiet() -> Guard {
    mothtrap::init(options().logger(|_| {}))
}

fn flush() {
    mothtrap::flush(FLUSH);
}

fn ok() -> Value {
    json!({"ok": true})
}

/// Sends each message with one capture and one flush.
fn send(texts: &[&str]) {
    for text in texts {
        mothtrap::capture_message(*text, Level::Info);
        flush();
    }
}

fn simple_message(text: &str) -> Value {
    let _guard = start();
    send(&[text]);
    ok()
}

/// Runs this program again. Its `main` thread panics, so the process ends.
fn child(name: &str) -> i32 {
    let status = Command::new(std::env::current_exe().unwrap())
        .arg(name)
        .status()
        .unwrap();
    exit_code(status)
}

/// The exit code of a shell: 128 and the number of the signal for a process that a signal ended.
fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status).map(|signal| 128 + signal);
    #[cfg(not(unix))]
    let signal = None;
    status.code().or(signal).unwrap_or(-1)
}

fn uncaught_exit_flush() -> Value {
    json!({
        "ok": true,
        "native_exit_code": child("child-with-no-sdk"),
        "child_exit_code": child("child-with-the-sdk"),
    })
}

fn handled_exception() -> Value {
    let _guard = start();
    mothtrap::capture_error(&Failure::new("contract handled_exception"));
    ok()
}

#[inline(never)]
fn contract_inner() -> u32 {
    mothtrap::capture_error(&Failure::new("contract frame_names")).map_or(0, |_| line!())
}

#[inline(never)]
fn contract_outer() -> (u32, u32) {
    (contract_inner(), line!())
}

fn frame_names() -> Value {
    let _guard = start();
    let (inner, outer) = contract_outer();
    json!({"ok": true, "expect": {"frames": [
        {"function": "contract_inner", "line": inner},
        {"function": "contract_outer", "line": outer},
    ]}})
}

fn exception_chain() -> Value {
    let _guard = start();
    mothtrap::capture_error(&Failure::chain(&["outer", "inner"]));
    ok()
}

fn exception_chain_source() -> Value {
    let _guard = start();
    let chains = [
        vec!["one"],
        vec!["two outer", "two inner"],
        vec!["three outer", "three middle", "three inner"],
    ];
    let mut expected = Vec::new();
    for chain in &chains {
        mothtrap::capture_error(&Failure::chain(chain));
        expected.push(json!({"message": chain[0], "sources": vec!["source"; chain.len() - 1]}));
    }
    json!({"ok": true, "expect": {"chains": expected}})
}

#[inline(never)]
fn in_app_rule_caller() {
    helper::in_app_helper_fail();
}

#[inline(never)]
fn in_app_rule() -> Value {
    let _guard = mothtrap::init(
        options()
            .in_app_include(["rust_plain"])
            .in_app_exclude(["rust_plain::helper"]),
    );
    in_app_rule_caller();
    json!({"ok": true, "expect": {"frames": [
        {"function": "in_app_helper_fail", "in_app": false},
        {"function": "in_app_rule_caller", "in_app": true},
        {"function": "in_app_rule", "in_app": true},
    ]}})
}

fn source_context() -> Value {
    let _guard = start();
    mothtrap::capture_error(&Failure::new("contract source_context"));
    json!({"ok": true, "expect": {
        "context_line": r#"mothtrap::capture_error(&Failure::new("contract source_context"));"#,
    }})
}

fn message_template() -> Value {
    let _guard = start();
    mothtrap::capture_message_with("Order {order} failed", Level::Error, json!({"order": 42}));
    ok()
}

fn log_levels() -> Value {
    let _guard = start();
    let levels = [
        Level::Debug,
        Level::Info,
        Level::Warning,
        Level::Error,
        Level::Critical,
        Level::Fatal,
    ];
    for level in levels {
        mothtrap::capture_message(format!("A {level} message"), level);
    }
    ok()
}

/// The SDK finds no user itself, and it has no option for the email. The app gives only the fields that go out.
fn user_check(has_email: bool) -> Value {
    let _guard = start();
    let user = User::new(42);
    mothtrap::set_user(if has_email { user.email("ana@example.com") } else { user });
    mothtrap::capture_message("User check", Level::Info);
    ok()
}

fn request_allow_list() -> Value {
    let _guard = start();
    let headers = [
        ("Authorization", "Bearer secret-auth-token"),
        ("Cookie", "session=session-secret-cookie"),
        ("X-Custom", "custom"),
        ("Accept", "text/html"),
        ("User-Agent", "contract"),
        ("Content-Type", "application/json"),
    ];
    web::request("request_allow_list", &headers, r#"{"name":"Ana"}"#);
    ok()
}

fn pii_server_scrub() -> Value {
    let _guard = mothtrap::init(options().request_body(RequestBody::Always));
    let headers = [
        ("Authorization", "Bearer secret-auth-token"),
        ("Cookie", "session=session-secret-cookie"),
        ("Content-Type", "application/json"),
    ];
    web::request(
        "pii_server_scrub",
        &headers,
        r#"{"email":"ana@example.com","password":"hunter2-secret"}"#,
    );
    ok()
}

fn breadcrumbs_context() -> Value {
    let _guard = start();
    mothtrap::add_breadcrumb(mothtrap::Breadcrumb::new("first step").category("app"));
    thread::sleep(Duration::from_millis(2));
    mothtrap::add_breadcrumb(mothtrap::Breadcrumb::new("second step").category("app"));
    mothtrap::set_tag("contract", "yes");
    mothtrap::set_context("order", json!({"id": 7}));
    mothtrap::capture_message("Breadcrumbs check", Level::Info);
    ok()
}

fn fingerprint_override() -> Value {
    let _guard = start();
    mothtrap::set_fingerprint(["contract-group"]);
    mothtrap::capture_error(&Failure::new("first"));
    mothtrap::capture_error(&std::io::Error::other("second"));
    ok()
}

fn dedupe() -> Value {
    let _guard = start();
    let mut last = Failure::new("contract dedupe");
    for _ in 0..10 {
        last = Failure::new("contract dedupe");
        mothtrap::capture_error(&last);
    }
    mothtrap::capture_error(&last);
    ok()
}

fn batching() -> Value {
    let _guard = start();
    for number in 1..=3 {
        mothtrap::capture_message(format!("Item {number}"), Level::Info);
    }
    ok()
}

fn gzip() -> Value {
    let _guard = start();
    mothtrap::set_extra("text", "x".repeat(1000));
    mothtrap::set_extra("more", "y".repeat(1000));
    mothtrap::capture_message("Large", Level::Info);
    ok()
}

fn one_flush_each(prefix: &str, count: usize) -> Value {
    let _guard = start();
    for number in 1..=count {
        send(&[&format!("{prefix} {number}")]);
    }
    ok()
}

fn invalid_key() -> Value {
    let errors = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&errors);
    let options = options().key(env("DISABLED_SERVER_KEY")).logger(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
    });
    let _guard = mothtrap::init(options);
    send(&["Disabled 1", "Disabled 2", "Disabled 3"]);
    json!({"ok": true, "sdk_errors": errors.load(Ordering::Relaxed)})
}

fn too_large() -> Value {
    let _guard = start();
    for number in 1..=4 {
        mothtrap::with_scope(|scope| {
            for name in ["a", "b", "c"] {
                scope.set_extra(name, name.repeat(1000));
            }
            mothtrap::capture_message(format!("Large {number}"), Level::Info);
        });
    }
    ok()
}

fn payload_budget() -> Value {
    let _guard = start();
    let deep = (0..20).fold(json!("leaf"), |deep, index| json!({format!("level{index}"): deep}));
    mothtrap::set_extra("deep", deep);
    let wide: std::collections::BTreeMap<_, _> = (0..2000)
        .map(|index| (format!("key{index}"), "v".repeat(2000)))
        .collect();
    mothtrap::set_extra("wide", wide);
    mothtrap::set_extra("long", "x".repeat(1_000_000));
    mothtrap::set_extra("list", (0..10_000).collect::<Vec<_>>());
    mothtrap::capture_message("Budget", Level::Info);
    ok()
}

fn queue_job() -> Value {
    let _guard = start();
    for job in ["FirstJob", "SecondJob"] {
        // A worker gives each job its own scope, so no data of one job goes into the event of the next job.
        mothtrap::with_isolated_scope(|scope| {
            scope.set_context("job", json!({"name": job, "queue": "default", "attempts": 1}));
            scope.set_transaction(job);
            if job == "FirstJob" {
                mothtrap::add_breadcrumb(mothtrap::Breadcrumb::new("first-job-crumb").category("queue.job"));
            }
            mothtrap::capture_error(&Failure::new(format!("{job} failed")));
        });
    }
    ok()
}

struct NoLogger;

impl log::Log for NoLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        false
    }

    fn log(&self, _: &log::Record<'_>) {}

    fn flush(&self) {}
}

fn log_no_double() -> Value {
    let _guard = start();
    mothtrap::integrations::log::SdkLogger::new(NoLogger)
        .install(log::LevelFilter::Info)
        .unwrap();
    let subscriber = tracing_subscriber::registry().with(mothtrap::integrations::tracing::layer());
    tracing::subscriber::set_global_default(subscriber).unwrap();
    let failure = Failure::new("contract log_no_double");
    mothtrap::capture_error(&failure);
    let error: &(dyn Error + 'static) = &failure;
    tracing::error!(error, "The order failed");
    log::error!(error:err = failure; "The order failed");
    ok()
}

fn sdk_never_throws() -> Value {
    let timeout = Duration::from_secs(2);
    let cases = [("down", env("DOWN_URL")), ("slow", env("URL")), ("html", env("URL"))];
    let cases: Vec<_> = cases
        .into_iter()
        .map(|(name, url)| {
            let started = Instant::now();
            let options = options().url(url).logger(|_| {}).shutdown_timeout(Duration::ZERO);
            let _guard = mothtrap::init(options);
            mothtrap::capture_message(format!("Never throws {name}"), Level::Info);
            mothtrap::flush(timeout);
            json!({"name": name, "ms": started.elapsed().as_millis() as u64, "ok": true})
        })
        .collect();
    json!({"ok": true, "timeout_ms": timeout.as_millis() as u64, "cases": cases})
}

async fn scope_task(name: &'static str, barrier: Arc<Barrier>) {
    mothtrap::set_user(User::new(format!("task-{name}")));
    mothtrap::set_tag("task", name);
    mothtrap::add_breadcrumb(mothtrap::Breadcrumb::new(format!("crumb-{name}")));
    barrier.wait().await;
    mothtrap::capture_message(format!("scope_isolation {name}"), Level::Info);
}

fn scope_isolation() -> Value {
    let _guard = start();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let barrier = Arc::new(Barrier::new(2));
        let tasks = ["a", "b"].map(|name| {
            let barrier = Arc::clone(&barrier);
            tokio::spawn(mothtrap::isolated(scope_task(name, barrier)))
        });
        for task in tasks {
            task.await.unwrap();
        }
    });
    mothtrap::capture_message("scope_isolation main", Level::Info);
    ok()
}

fn server_name_os() -> Value {
    let _guard = start();
    mothtrap::capture_message("contract server_name_os", Level::Info);
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_else(|_| {
        let output = Command::new("hostname").output().unwrap();
        String::from_utf8(output.stdout).unwrap()
    });
    json!({"ok": true, "expect": {"server_name": name.trim()}})
}

fn queue_overflow() -> Value {
    let size = 5;
    let _guard = mothtrap::init(options().max_queue_size(size).logger(|_| {}));
    let started = Instant::now();
    let captured = size * 8;
    for number in 0..captured {
        mothtrap::capture_message(format!("contract queue_overflow {number}"), Level::Info);
    }
    let time = started.elapsed().as_millis() as u64;
    flush();
    json!({"ok": true, "queue_size": size, "captured": captured, "capture_ms": time})
}

fn wait_for_the_pause() {
    thread::sleep(outage_pause() + Duration::from_millis(500));
}

fn outage_paused() -> Value {
    let _guard = start_quiet();
    send(&["outage first"]);
    let started = Instant::now();
    send(&["outage paused 1", "outage paused 2", "outage paused 3"]);
    json!({"ok": true, "paused_ms": started.elapsed().as_millis() as u64})
}

fn outage_probe() -> Value {
    let _guard = start_quiet();
    send(&["outage first"]);
    wait_for_the_pause();
    send(&["outage probe", "outage paused 1", "outage paused 2"]);
    ok()
}

fn outage_recovery() -> Value {
    let _guard = start_quiet();
    send(&["outage first", "outage paused 1"]);
    wait_for_the_pause();
    send(&["outage back 1", "outage back 2", "outage back 3"]);
    ok()
}

fn outage_foreign_refusal() -> Value {
    let _guard = start_quiet();
    send(&["outage first", "outage paused 1"]);
    wait_for_the_pause();
    send(&["outage probe", "outage paused 2"]);
    wait_for_the_pause();
    send(&["outage back"]);
    ok()
}

fn outage_queue() -> Value {
    let _guard = start_quiet();
    mothtrap::capture_message("outage first", Level::Info);
    let first = thread::spawn(flush);
    thread::sleep(Duration::from_millis(200));
    for number in 1..=3 {
        mothtrap::capture_message(format!("outage waiting {number}"), Level::Info);
    }
    first.join().unwrap();
    wait_for_the_pause();
    send(&["outage back"]);
    ok()
}

fn run(scenario: &str) -> Option<Value> {
    Some(match scenario {
        "exception_basic" => {
            child("child-basic");
            ok()
        }
        "uncaught_exit_flush" => uncaught_exit_flush(),
        "handled_exception" => handled_exception(),
        "frame_names" => frame_names(),
        "exception_chain" => exception_chain(),
        "exception_chain_source" => exception_chain_source(),
        "in_app_rule" => in_app_rule(),
        "source_context" => source_context(),
        "message_template" => message_template(),
        "log_levels" => log_levels(),
        "release_environment" => simple_message("Release check"),
        "user_default" => user_check(false),
        "user_opt_in" => user_check(true),
        "request_allow_list" => request_allow_list(),
        "pii_server_scrub" => pii_server_scrub(),
        "breadcrumbs_context" => breadcrumbs_context(),
        "fingerprint_override" => fingerprint_override(),
        "dedupe" => dedupe(),
        "batching" => batching(),
        "gzip" => gzip(),
        "idempotent_retry" | "retry_5xx" => simple_message("Retry me"),
        "retry_after" => simple_message("Retry me later"),
        "retry_limit" => {
            let _guard = start_quiet();
            send(&["Never accepted"]);
            ok()
        }
        "rate_limit" => one_flush_each("Limited", 4),
        "unsupported_type" | "unsupported_type_legacy_header" => one_flush_each("Unsupported", 2),
        "protocol_header" => simple_message("Protocol check"),
        "invalid_key" => invalid_key(),
        "too_large" => too_large(),
        "payload_budget" => payload_budget(),
        "queue_job" => queue_job(),
        "log_no_double" => log_no_double(),
        "sdk_never_throws" => sdk_never_throws(),
        "scope_isolation" => scope_isolation(),
        "server_name_os" => server_name_os(),
        "queue_overflow" => queue_overflow(),
        "outage_pause" | "outage_proxy_error" => outage_paused(),
        "outage_probe" => outage_probe(),
        "outage_foreign_refusal" => outage_foreign_refusal(),
        "outage_queue" => outage_queue(),
        "outage_recovery"
        | "outage_html_answer"
        | "outage_redirect"
        | "outage_large_answer"
        | "outage_retry_after"
        | "outage_key_refused" => outage_recovery(),
        _ => return None,
    })
}

fn main() -> ExitCode {
    let scenario = std::env::args().next_back().unwrap_or_default();
    match scenario.as_str() {
        // The programs of `exception_basic` and `uncaught_exit_flush`.
        "child-basic" => {
            let _guard = start();
            panic!("contract exception_basic");
        }
        "child-with-the-sdk" => {
            let _guard = start();
            panic!("contract uncaught_exit_flush");
        }
        "child-with-no-sdk" => panic!("contract uncaught_exit_flush"),
        _ => {}
    }
    let Some(output) = run(&scenario) else {
        eprintln!("Unknown scenario: {scenario}");
        return ExitCode::from(2);
    };
    println!("{output}");
    ExitCode::SUCCESS
}
