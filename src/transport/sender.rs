//! Sends a batch with the retry rules of the protocol (`PROTOCOL.md`, section 7).

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::http::{Answer, Http};
use super::state::{State, whole_seconds};
use super::worker::Shared;
use crate::event::EventId;
use crate::logger::{Logger, events};
use crate::options::Options;
use crate::{NAME, VERSION, lock, random, time, url};

/// The maximum time of the requests and the waits of one batch.
const MAX_SPENT: Duration = Duration::from_secs(15);
/// The time with no send after the server refused the key.
const TURN_OFF: Duration = Duration::from_secs(600);
/// The maximum wait that a server that is not Mothtrap can ask for.
const MAX_FOREIGN_WAIT: Duration = Duration::from_secs(3600);
/// The wait after a `429` with no time in it.
const LIMIT: Duration = Duration::from_secs(60);

/// One event as JSON.
#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub(crate) id: EventId,
    pub(crate) json: Vec<u8>,
}

/// The names of the active integrations, for `sdk.integrations`.
pub(crate) type Integrations = Arc<Mutex<Vec<&'static str>>>;

/// Sends the batches of one client.
pub(crate) struct Sender {
    http: Http,
    host: String,
    state: Arc<State>,
    logger: Logger,
    integrations: Integrations,
    max_retries: u32,
    max_retry_wait: Duration,
    outage_pause: Duration,
}

impl Sender {
    pub(crate) fn new(
        http: Http,
        url: &str,
        options: &Options,
        state: Arc<State>,
        logger: Logger,
        integrations: Integrations,
    ) -> Self {
        Self {
            http,
            host: url::host(url),
            state,
            logger,
            integrations,
            max_retries: options.max_retries,
            max_retry_wait: options.max_retry_wait,
            outage_pause: options.outage_pause,
        }
    }

    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    /// Sends the items. Returns the number of the items that have a final answer of Mothtrap.
    pub(super) fn send(&self, items: &[Item], shared: &Shared) -> usize {
        self.send_batch(items, shared, true)
    }

    fn send_batch(&self, items: &[Item], shared: &Shared, can_split: bool) -> usize {
        if let Some(cause) = self.state.refusal() {
            self.logger.lost(items.len(), &cause);
            return 0;
        }
        // The first send after an outage pause is the probe. It has no retry.
        let max_retries = if self.state.needs_probe() { 0 } else { self.max_retries };
        let mut attempt = 0;
        let mut spent = Duration::ZERO;
        let mut is_told = false;
        loop {
            attempt += 1;
            let started = Instant::now();
            let result = self.http.post(&self.body(items));
            spent += started.elapsed();
            let has_time = |wait: Duration| attempt <= max_retries && spent.saturating_add(wait) <= MAX_SPENT;
            // Waits before the next request. The wait when there is a next request.
            let retry = |wait: Duration| {
                let can_retry = has_time(wait) && !shared.is_stopped();
                if can_retry {
                    shared.wait(wait);
                }
                (can_retry && !shared.is_stopped()).then_some(wait)
            };
            let answer = match result {
                Ok(answer) => answer,
                Err(cause) => {
                    shared.set_cause(Some(&cause));
                    if let Some(wait) = retry(backoff(attempt)) {
                        spent += wait;
                        continue;
                    }
                    self.start_pause(items.len(), &cause, None, shared);
                    return 0;
                }
            };
            let status = answer.status;
            let code = error_field(&answer, "code");
            let limits = answer.rate_limits.as_deref();
            let cause = format!("the answer {}", with_code(status, code));

            if status == 408 || status >= 500 {
                shared.set_cause(Some(&cause));
                let asked = retry_after(&answer, code.is_some());
                let is_short = asked.is_none_or(|wait| wait <= self.max_retry_wait);
                let can_retry = matches!(status, 408 | 500 | 502 | 503 | 504) && is_short;
                if can_retry && let Some(wait) = retry(asked.unwrap_or_else(|| backoff(attempt))) {
                    spent += wait;
                    continue;
                }
                self.state.read_header(limits);
                self.start_pause(items.len(), &cause, asked, shared);
                return 0;
            }
            if !is_from_mothtrap(&answer, code) {
                let wait = retry_after(&answer, false);
                self.start_pause(items.len(), &foreign(&answer), wait, shared);
                return 0;
            }

            // Mothtrap answered, so an outage is over.
            self.state.resume();
            if status < 300 || status == 422 {
                shared.set_cause(None);
                if self.state.read_header(limits) {
                    self.tell_limit("a rate limit of the server", 0, shared);
                }
                return items.len();
            }
            shared.set_cause(Some(&cause));
            if status == 429 {
                let wait = retry_after(&answer, code.is_some()).unwrap_or(LIMIT);
                if !self.state.read_header(limits) {
                    self.state.limit(wait);
                }
                let can_retry = wait <= self.max_retry_wait && has_time(wait);
                // One line for the retries of a batch, and one line for its loss.
                if !(can_retry && is_told) {
                    let lost = if can_retry { 0 } else { items.len() };
                    self.tell_limit(&cause, lost, shared);
                    is_told = true;
                }
                if can_retry && retry(wait).is_some() {
                    spent += wait;
                    continue;
                }
                return 0;
            }
            let is_too_large = status == 413 || code == Some("too_many_items");
            if is_too_large && can_split && items.len() > 1 {
                let (first, second) = items.split_at(items.len() / 2);
                return self.send_batch(first, shared, false) + self.send_batch(second, shared, false);
            }
            if matches!(status, 401 | 403 | 404 | 405) {
                self.state.disable(with_code(status, code), TURN_OFF);
                self.logger.problem(&turn_off(&answer, code));
                return 0;
            }
            let detail = if code.is_none() && answer.body.is_none() {
                " with a body that is not JSON"
            } else {
                ""
            };
            let line = format!(
                "The server answered {}{detail}. The SDK dropped the batch.",
                with_code(status, code)
            );
            self.logger.problem(&line);
            self.logger.lost(items.len(), &cause);
            return 0;
        }
    }

    /// The body of a request.
    fn body(&self, items: &[Item]) -> Vec<u8> {
        let packages = json!([{"name": "cargo:mothtrap", "version": VERSION}]);
        let integrations = lock(&self.integrations).clone();
        let sdk = if integrations.is_empty() {
            json!({"name": NAME, "version": VERSION, "packages": packages})
        } else {
            json!({"name": NAME, "version": VERSION, "packages": packages, "integrations": integrations})
        };
        let size: usize = items.iter().map(|item| item.json.len() + 80).sum();
        let mut body = Vec::with_capacity(size + 256);
        body.extend(format!(r#"{{"sent_at":"{}","sdk":{sdk},"items":["#, time::now()).bytes());
        for (index, item) in items.iter().enumerate() {
            let comma = if index == 0 { "" } else { "," };
            body.extend(format!(r#"{comma}{{"type":"event","id":"{}","data":"#, item.id).bytes());
            body.extend(&item.json);
            body.push(b'}');
        }
        body.extend(b"]}");
        body
    }

    /// Drops the events, starts an outage pause and writes one line.
    fn start_pause(&self, count: usize, cause: &str, asked: Option<Duration>, shared: &Shared) {
        let pause = self.outage_pause.max(asked.unwrap_or_default());
        shared.set_cause(Some(cause));
        self.state.pause(pause);
        self.logger.lost(count, cause);
        let waiting = shared.drop_waiting();
        if waiting > 0 {
            self.logger.lost(waiting, "an outage pause");
        }
        if !shared.is_closing() {
            self.logger.event(&format!(
                "The send to {} failed. The cause is {cause}. The SDK drops all events for {} seconds.",
                self.host,
                pause.as_secs_f64().round(),
            ));
        }
    }

    /// Writes one line when the SDK drops events because of a rate limit.
    fn tell_limit(&self, cause: &str, lost: usize, shared: &Shared) {
        let wait = self.state.limited_for();
        if wait.is_some() {
            shared.set_cause(Some(cause));
        }
        if shared.is_closing() || (wait.is_none() && lost == 0) {
            return;
        }
        let mut line = format!("The server {} limits the events. The cause is {cause}.", self.host);
        if lost > 0 {
            let _ = write!(line, " The SDK dropped {}.", events(lost));
        }
        if let Some(wait) = wait {
            let seconds = wait.as_secs_f64().round().max(1.0);
            let _ = write!(line, " The SDK drops all events for {seconds} seconds.");
        }
        self.logger.event(&line);
    }
}

/// A random wait between 0 and 1, 2 or 4 seconds.
fn backoff(attempt: u32) -> Duration {
    let maximum = 2_f64.powi(attempt.clamp(1, 6) as i32 - 1);
    Duration::from_secs_f64(random() * maximum)
}

fn error_field<'a>(answer: &'a Answer, name: &str) -> Option<&'a str> {
    answer.body.as_ref()?.get("error")?.get(name)?.as_str()
}

fn with_code(status: u16, code: Option<&str>) -> String {
    code.map_or_else(|| status.to_string(), |code| format!("{status} {code}"))
}

/// Reads `Retry-After`: whole seconds, or an HTTP date. With no error code of Mothtrap, the answer can be from a
/// proxy, so the wait is 1 hour at most.
fn retry_after(answer: &Answer, is_mothtrap: bool) -> Option<Duration> {
    let text = answer.retry_after.as_deref()?;
    let wait = whole_seconds(text).or_else(|| {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        Some(Duration::from_secs(
            time::parse_http_date(text.trim())?.saturating_sub(now),
        ))
    })?;
    Some(if is_mothtrap { wait } else { wait.min(MAX_FOREIGN_WAIT) })
}

/// Finds an answer of a proxy or of another server.
///
/// A `2xx` of Mothtrap has the result of the batch. A `3xx` never comes from Mothtrap. A refusal of Mothtrap has an
/// error code. With no code, it can be a proxy that fails for a short time.
fn is_from_mothtrap(answer: &Answer, code: Option<&str>) -> bool {
    match answer.status {
        ..=299 => answer
            .body
            .as_ref()
            .and_then(|body| body.get("items"))
            .is_some_and(Value::is_array),
        300..=399 => false,
        401 | 403 | 404 | 405 => code.is_some(),
        _ => true,
    }
}

fn foreign(answer: &Answer) -> String {
    let status = answer.status;
    match status {
        300..=399 => {
            let target = answer
                .location
                .as_deref()
                .map_or_else(|| "no address".to_owned(), url::host);
            format!("the answer {status}, a redirect to {target}. The SDK does not follow a redirect")
        }
        404 => format!(
            "the answer {status}, which is not from Mothtrap. The server is older than v0.4.0, or the URL is wrong"
        ),
        _ => format!("the answer {status}, which is not from Mothtrap"),
    }
}

fn turn_off(answer: &Answer, code: Option<&str>) -> String {
    let fix = match code.unwrap_or_default() {
        "missing_key" | "malformed_key" => {
            "Set the key option (MOTHTRAP_KEY) to the server key of the project. A server key starts with mts_."
        }
        "invalid_key" => "Copy the current server key from the Keys page of the project.",
        "key_disabled" => "Turn the key on in the Keys page, or use another key.",
        "key_in_query" => "Send the server key in the Authorization header.",
        "server_key_in_browser" => "A Rust app does not send Origin. Look for a proxy that adds it.",
        "unknown_version" => "The server is older than v0.4.0. Upgrade the server.",
        _ => "Read the answer of the server.",
    };
    let message = error_field(answer, "message")
        .map(|text| format!(" ({text})"))
        .unwrap_or_default();
    format!(
        "The server refused the batch with {}{message}. The SDK sends nothing more for 10 minutes. {fix}",
        with_code(answer.status, code)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(status: u16, body: Value) -> Answer {
        Answer {
            status,
            body: Some(body),
            ..Answer::default()
        }
    }

    #[test]
    fn the_backoff_has_full_jitter() {
        for (attempt, maximum) in [(1, 1.0), (2, 2.0), (3, 4.0), (60, 32.0)] {
            let waits: Vec<_> = (0..200).map(|_| backoff(attempt).as_secs_f64()).collect();
            assert!(waits.iter().all(|wait| (0.0..=maximum).contains(wait)));
            assert!(waits.iter().any(|wait| *wait > maximum / 2.0) && waits.iter().any(|wait| *wait < maximum / 2.0));
        }
    }

    #[test]
    fn finds_the_answers_of_another_server() {
        let is_from = |status, body: Value| {
            let answer = answer(status, body);
            is_from_mothtrap(&answer, error_field(&answer, "code"))
        };
        let error = json!({"error": {"code": "invalid_key"}});
        assert!(is_from(202, json!({"items": []})) && !is_from(200, json!({})) && !is_from(200, json!("ok")));
        assert!(!is_from(302, error.clone()) && is_from(401, error) && !is_from(403, json!({})));
        assert!(is_from(400, json!({})));
    }

    #[test]
    fn a_proxy_cannot_ask_for_a_long_wait() {
        let mut found = answer(503, json!({}));
        let mut read = |text: &str, is_mothtrap| {
            found.retry_after = Some(text.to_owned());
            retry_after(&found, is_mothtrap).map(|wait| wait.as_secs())
        };
        assert_eq!(read("999999", true), Some(999_999));
        assert_eq!(read("999999", false), Some(3600));
        assert_eq!(read("Wed, 21 Oct 2015 07:28:00 GMT", true), Some(0));
        assert_eq!((read("soon", true), read("-1", true)), (None, None));
    }

    #[test]
    fn a_redirect_tells_only_its_host() {
        let mut found = answer(302, json!({}));
        found.location = Some("https://ana:hunter2@login.test/x?token=1".into());
        assert_eq!(
            foreign(&found),
            "the answer 302, a redirect to login.test. The SDK does not follow a redirect"
        );
        found.location = None;
        assert!(foreign(&found).contains("no address"));
    }

    #[test]
    fn a_refused_key_tells_the_fix() {
        let error = json!({"error": {"code": "invalid_key", "message": "The key is wrong."}});
        assert_eq!(
            turn_off(&answer(401, error), Some("invalid_key")),
            "The server refused the batch with 401 invalid_key (The key is wrong.). The SDK sends nothing more for \
             10 minutes. Copy the current server key from the Keys page of the project."
        );
    }
}
