//! The panic hook.

use std::panic::{self, PanicHookInfo};
use std::sync::Once;
use std::thread;

use crate::busy::is_busy;
use crate::client::{self, Capture};
use crate::event::{Level, Mechanism};
use crate::scope::{Place, Scope, is_in_task};

static INSTALL: Once = Once::new();

/// Installs the hook one time. It calls the hook from before.
pub(crate) fn install() {
    // `set_hook` panics on a thread that panics.
    if thread::panicking() {
        return;
    }
    INSTALL.call_once(|| {
        let before = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            capture(info);
            before(info);
        }));
    });
}

/// Sends the panic. A panic in here ends the process, so no code of the app runs.
fn capture(info: &PanicHookInfo<'_>) {
    // The SDK catches the panics of the code that it calls, for example of `before_send`.
    if is_busy() {
        return;
    }
    let Some(client) = client::current().filter(|client| client.options().panic_hook) else {
        return;
    };
    let payload = info.payload();
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("The panic has no text");
    let aborts = cfg!(panic = "abort");
    // A runtime or a middleware usually catches a panic in a task, and a panic in another thread ends that thread.
    let ends_process = aborts || (thread::current().name() == Some("main") && !is_in_task());
    let level = if ends_process { Level::Fatal } else { Level::Error };
    let scope = Scope::current();
    let mechanism = Mechanism::new("panic", false);
    let place = info.location().map(|location| Place {
        file: location.file().to_owned().into(),
        line: location.line(),
        column: Some(location.column()),
    });
    client.capture_panic(text, Capture::new(&scope, level, mechanism, place));
    if aborts {
        // No guard runs. With an unwind, the guard of `init` waits for the send.
        client.flush(client.options().shutdown_timeout);
    }
}
