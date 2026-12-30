//! When the SDK sends nothing: an outage pause, a rate limit or a refused key.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::lock;

/// The waits of one client. The thread of the app reads them before it builds an event.
#[derive(Debug, Default)]
pub(crate) struct State {
    waits: Mutex<Waits>,
}

#[derive(Debug, Default)]
struct Waits {
    paused_until: Option<Instant>,
    /// The first send after a pause has no retry.
    needs_probe: bool,
    limited_until: Option<Instant>,
    disabled_until: Option<Instant>,
    /// The answer that turned the client off, for example `401 invalid_key`.
    refusal: String,
}

/// The time that is left, or `None` when the time is over.
fn left(until: Option<Instant>) -> Option<Duration> {
    until?
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
}

/// The later one of two times.
fn extend(until: Option<Instant>, time: Duration) -> Option<Instant> {
    // A time that is too long for an `Instant` is a year.
    let now = Instant::now();
    let new = now
        .checked_add(time)
        .or_else(|| now.checked_add(Duration::from_secs(31_536_000)));
    new.max(until)
}

impl State {
    /// Why the SDK drops a new event now, for the debug log.
    pub(crate) fn refusal(&self) -> Option<String> {
        let waits = lock(&self.waits);
        if left(waits.disabled_until).is_some() {
            let answer = &waits.refusal;
            return Some(format!("that the server refused the key or the URL with {answer}"));
        }
        if left(waits.paused_until).is_some() {
            return Some("an outage pause".to_owned());
        }
        left(waits.limited_until).map(|_| "a rate limit".to_owned())
    }

    /// Starts an outage pause. A new pause never makes an old one shorter.
    pub(crate) fn pause(&self, time: Duration) {
        let mut waits = lock(&self.waits);
        waits.paused_until = extend(waits.paused_until, time);
        waits.needs_probe = true;
    }

    pub(crate) fn is_paused(&self) -> bool {
        left(lock(&self.waits).paused_until).is_some()
    }

    pub(crate) fn needs_probe(&self) -> bool {
        lock(&self.waits).needs_probe
    }

    /// Ends the outage.
    pub(crate) fn resume(&self) {
        let mut waits = lock(&self.waits);
        waits.paused_until = None;
        waits.needs_probe = false;
    }

    /// Turns the client off for a time.
    pub(crate) fn disable(&self, answer: String, time: Duration) {
        let mut waits = lock(&self.waits);
        waits.disabled_until = extend(None, time);
        waits.refusal = answer;
    }

    /// Starts a rate limit.
    pub(crate) fn limit(&self, time: Duration) {
        let mut waits = lock(&self.waits);
        waits.limited_until = extend(waits.limited_until, time);
    }

    /// The time until the end of the rate limit.
    pub(crate) fn limited_for(&self) -> Option<Duration> {
        left(lock(&self.waits).limited_until)
    }

    /// Reads the header `Mothtrap-Rate-Limits`: `<seconds>:<types>:<scope>[:<reason>]`, with `,` between the
    /// entries and `;` between the types. Returns true for an entry with the right form, also for another type.
    pub(crate) fn read_header(&self, header: Option<&str>) -> bool {
        let mut is_read = false;
        for entry in header.unwrap_or_default().split(',') {
            let parts: Vec<&str> = entry.trim().split(':').collect();
            let [seconds, types, _, ..] = parts.as_slice() else {
                continue;
            };
            let Some(time) = whole_seconds(seconds) else {
                continue;
            };
            is_read = true;
            let mut types = types.split(';').filter(|name| !name.is_empty()).peekable();
            // No type is a limit for all the types.
            if types.peek().is_none() || types.any(|name| name == "event") {
                self.limit(time);
            }
        }
        is_read
    }
}

/// Reads a number of seconds: only digits.
pub(crate) fn whole_seconds(text: &str) -> Option<Duration> {
    let text = text.trim();
    let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    // A number that is too long for `u64` is a very long time.
    is_number.then(|| Duration::from_secs(text.parse().unwrap_or(u64::MAX)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(100);
    const SHORT: Duration = Duration::from_secs(10);

    #[test]
    fn a_pause_does_not_get_shorter_and_ends_with_an_answer() {
        let state = State::default();
        assert_eq!(
            (state.refusal(), state.is_paused(), state.needs_probe()),
            (None, false, false)
        );
        state.pause(LONG);
        state.pause(SHORT);
        assert!(left(lock(&state.waits).paused_until).unwrap() > SHORT);
        assert_eq!(state.refusal().as_deref(), Some("an outage pause"));
        assert!(state.needs_probe());
        state.resume();
        assert_eq!(
            (state.refusal(), state.is_paused(), state.needs_probe()),
            (None, false, false)
        );
        // The probe stays after the end of the pause.
        state.pause(Duration::ZERO);
        assert_eq!((state.is_paused(), state.needs_probe()), (false, true));
        state.pause(Duration::MAX);
        assert!(state.is_paused());
    }

    #[test]
    fn a_refused_key_turns_the_client_off() {
        let state = State::default();
        state.disable("401 invalid_key".into(), LONG);
        assert_eq!(
            state.refusal().as_deref(),
            Some("that the server refused the key or the URL with 401 invalid_key")
        );
        state.disable("401 invalid_key".into(), Duration::ZERO);
        assert_eq!(state.refusal(), None);
    }

    #[test]
    fn reads_the_rate_limit_header() {
        let read = |header: &str| {
            let state = State::default();
            let is_read = state.read_header(Some(header));
            let seconds = state.limited_for().map_or(0, |time| time.as_secs_f64().round() as u64);
            (is_read, seconds)
        };
        assert_eq!(read("60::key"), (true, 60));
        assert_eq!(read("60:event:key:rate_limited"), (true, 60));
        assert_eq!(read("60:session;event:project"), (true, 60));
        assert_eq!(read("60:session:project"), (true, 0));
        assert_eq!(read("60:session:project, 5:event:key"), (true, 5));
        assert_eq!(read("5::key,90::key,7::key"), (true, 90));
        for header in ["", "60", "60:event", "x:event:key", "-5:event:key", "1.5:event:key"] {
            assert_eq!(read(header), (false, 0), "{header}");
        }
        assert!(!State::default().read_header(None));
        assert_eq!(
            whole_seconds("99999999999999999999999"),
            Some(Duration::from_secs(u64::MAX))
        );
    }
}
