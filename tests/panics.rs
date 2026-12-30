//! The panic hook, in threads and in tasks. `tests/main_thread.rs` has the panic of the `main` thread.

#![allow(clippy::unwrap_used, reason = "a test stops at the first failure")]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once};
use std::thread;
use std::time::{Duration, Instant};

use common::{Answer, Server, in_memory, one_at_a_time, sent};
use mothtrap::{Level, User};

static BEFORE: AtomicUsize = AtomicUsize::new(0);

/// The hook of the app, before the first `init`. It counts its calls and prints nothing.
fn hook_of_the_app() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        std::panic::set_hook(Box::new(|_| {
            BEFORE.fetch_add(1, Ordering::SeqCst);
        }));
    });
}

#[test]
fn a_panic_in_a_thread_is_an_event_and_the_old_hook_runs() {
    let _one = one_at_a_time();
    hook_of_the_app();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let before = BEFORE.load(Ordering::SeqCst);
    let line = line!() + 3;
    let result = thread::spawn(|| {
        mothtrap::set_user(User::new(7));
        panic!("The order {} is lost", 42);
    });
    assert!(result.join().is_err());
    assert_eq!(BEFORE.load(Ordering::SeqCst), before + 1);
    let event = sent(&transport).remove(0);
    let exception = &event.exceptions[0];
    assert_eq!(
        (exception.kind.as_deref(), exception.message.as_deref()),
        (Some("panic"), Some("The order 42 is lost"))
    );
    let mechanism = exception.mechanism.as_ref().unwrap();
    assert_eq!((mechanism.kind.as_str(), mechanism.handled), ("panic", Some(false)));
    // The process does not end.
    assert_eq!(event.level, Level::Error);
    assert_eq!(event.user.unwrap().id.as_deref(), Some("7"));
    let frame = &exception.frames[0];
    assert_eq!(frame.line, Some(line));
    assert!(
        frame.function.as_deref().unwrap().contains("a_panic_in_a_thread"),
        "{frame:?}"
    );
    let has_sdk = |module: &str| module.starts_with("mothtrap") || module.starts_with("std::panicking");
    assert!(
        !exception
            .frames
            .iter()
            .any(|frame| frame.module.as_deref().is_some_and(has_sdk))
    );
}

#[test]
fn a_panic_with_other_data_has_a_text() {
    let _one = one_at_a_time();
    hook_of_the_app();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    assert!(thread::spawn(|| std::panic::panic_any(7)).join().is_err());
    assert!(
        thread::spawn(|| std::panic::panic_any(String::from("own")))
            .join()
            .is_err()
    );
    let events = sent(&transport);
    assert_eq!(
        events[0].exceptions[0].message.as_deref(),
        Some("The panic has no text")
    );
    assert_eq!(events[1].exceptions[0].message.as_deref(), Some("own"));
}

#[test]
fn a_panic_does_not_hold_its_thread() {
    let _one = one_at_a_time();
    hook_of_the_app();
    let server = Server::start([Answer::accepted().after(common::LONG)]);
    let _guard = mothtrap::init(server.options().shutdown_timeout(Duration::from_millis(100)));
    let start = Instant::now();
    for _ in 0..3 {
        assert!(thread::spawn(|| panic!("a test panic")).join().is_err());
    }
    // One request has a time limit of 5 seconds.
    assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
}

#[test]
fn a_panic_in_a_task_has_the_scope_of_the_task() {
    let _one = one_at_a_time();
    hook_of_the_app();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let result = runtime.block_on(async {
        let task = tokio::spawn(mothtrap::isolated(async {
            mothtrap::set_transaction("send_mail");
            tokio::task::yield_now().await;
            panic!("a test panic");
        }));
        task.await
    });
    assert!(result.unwrap_err().is_panic());
    let event = sent(&transport).remove(0);
    assert_eq!(
        (event.level, event.transaction.as_deref()),
        (Level::Error, Some("send_mail"))
    );
}

#[test]
fn the_app_can_turn_the_hook_off() {
    let _one = one_at_a_time();
    hook_of_the_app();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options.panic_hook(false));
    assert!(thread::spawn(|| panic!("a test panic")).join().is_err());
    assert!(sent(&transport).is_empty());
}

#[test]
fn many_threads_can_capture_at_the_same_time() {
    let _one = one_at_a_time();
    hook_of_the_app();
    let (options, transport) = in_memory();
    let _guard = mothtrap::init(options);
    let count = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..8)
        .map(|thread| {
            let count = Arc::clone(&count);
            thread::spawn(move || {
                for number in 0..20 {
                    if mothtrap::capture_message(format!("{thread} {number}"), Level::Info).is_some() {
                        count.fetch_add(1, Ordering::SeqCst);
                    }
                }
                panic!("a test panic");
            })
        })
        .collect();
    for thread in threads {
        assert!(thread.join().is_err());
    }
    let panics = 8;
    assert_eq!(sent(&transport).len(), count.load(Ordering::SeqCst) + panics);
}
