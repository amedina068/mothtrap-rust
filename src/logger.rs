//! The log of the SDK for its own problems.

use std::collections::HashSet;
use std::fmt;
use std::io::Write as _;
use std::sync::{Arc, LazyLock, Mutex};

use regex::{NoExpand, Regex};

use crate::busy::guarded;
use crate::lock;

/// The text in place of the key.
const FILTERED: &str = "[Filtered]";

static KEY_FORM: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\b(?:mt|rb)[sp]_[0-9A-Za-z]{8,}").ok());

/// A function of the app that gets each line.
pub(crate) type Writer = Arc<dyn Fn(&str) + Send + Sync>;

/// Writes the problems of the SDK to stderr, or to the function of the app.
///
/// Each problem goes out one time, so a broken setup does not fill the log. A debug line goes out only with the
/// option `debug`.
#[derive(Clone)]
pub(crate) struct Logger {
    writer: Option<Writer>,
    debug: bool,
    key: Option<Arc<str>>,
    seen: Arc<Mutex<HashSet<String>>>,
}

impl fmt::Debug for Logger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Logger")
            .field("debug", &self.debug)
            .finish_non_exhaustive()
    }
}

impl Logger {
    /// `key` goes out in no line. An HTTP library can put it in an error text.
    pub(crate) fn new(writer: Option<Writer>, debug: bool, key: Option<&str>) -> Self {
        Self {
            writer,
            debug,
            key: key.filter(|key| !key.is_empty()).map(Arc::from),
            seen: Arc::default(),
        }
    }

    /// Writes a problem one time.
    pub(crate) fn problem(&self, text: &str) {
        // The text can have a part of an answer, so the list has a limit.
        let mut seen = lock(&self.seen);
        let is_new = seen.len() < 100 && seen.insert(text.to_owned());
        drop(seen);
        if is_new {
            self.write(text);
        }
    }

    /// Writes a line each time.
    pub(crate) fn event(&self, text: &str) {
        self.write(text);
    }

    /// Writes a line only with the option `debug`.
    pub(crate) fn debug(&self, text: impl FnOnce() -> String) {
        if self.debug {
            self.write(&text());
        }
    }

    /// Tells in the debug log why an event did not go out. The line has no data of the event.
    pub(crate) fn lost(&self, count: usize, cause: &str) {
        self.debug(|| format!("The SDK did not send {}. The cause is {cause}.", events(count)));
    }

    fn write(&self, text: &str) {
        let mut text = text.to_owned();
        if let Some(key) = &self.key {
            text = text.replace(&**key, FILTERED);
        }
        let text = KEY_FORM.as_ref().map_or_else(
            || text.clone(),
            |form| form.replace_all(&text, NoExpand(FILTERED)).into_owned(),
        );
        let line = format!("[mothtrap] {}", text.replace(['\n', '\r'], " "));
        match &self.writer {
            // A panic in the logger of the app goes nowhere.
            Some(writer) => drop(guarded(|| writer(&line))),
            // `eprintln!` panics when stderr is closed.
            None => drop(writeln!(std::io::stderr(), "{line}")),
        }
    }
}

/// `1 event` or `3 events`.
pub(crate) fn events(count: usize) -> String {
    if count == 1 {
        "1 event".to_owned()
    } else {
        format!("{count} events")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A logger and its lines.
    pub(crate) fn memory(debug: bool, key: Option<&str>) -> (Logger, Arc<Mutex<Vec<String>>>) {
        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        let writer = Arc::clone(&lines);
        let write = move |line: &str| lock(&writer).push(line.to_owned());
        (Logger::new(Some(Arc::new(write)), debug, key), lines)
    }

    #[test]
    fn a_problem_goes_out_one_time_and_a_debug_line_only_with_the_option() {
        let (logger, lines) = memory(false, None);
        logger.problem("a");
        logger.problem("a");
        logger.event("b");
        logger.event("b");
        logger.debug(|| "c".into());
        assert_eq!(*lock(&lines), ["[mothtrap] a", "[mothtrap] b", "[mothtrap] b"]);
        let (logger, lines) = memory(true, None);
        logger.lost(1, "a rate limit");
        logger.lost(2, "a rate limit");
        assert_eq!(
            *lock(&lines),
            [
                "[mothtrap] The SDK did not send 1 event. The cause is a rate limit.",
                "[mothtrap] The SDK did not send 2 events. The cause is a rate limit.",
            ]
        );
    }

    #[test]
    fn no_line_has_the_key() {
        let key = "my own key";
        let other = format!("mts_{}", "0a".repeat(16));
        let (logger, lines) = memory(false, Some(key));
        logger.event(&format!("bad header: Bearer {key}\nand {other}"));
        assert_eq!(
            *lock(&lines),
            ["[mothtrap] bad header: Bearer [Filtered] and [Filtered]"]
        );
    }

    #[test]
    fn a_panic_in_the_logger_of_the_app_goes_nowhere() {
        let logger = Logger::new(Some(Arc::new(|_: &str| panic!("a test panic"))), false, None);
        logger.event("a");
    }
}
