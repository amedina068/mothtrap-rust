//! A small HTTP server that plays the part of Mothtrap, and helpers for the global client.

#![allow(dead_code, reason = "each test file uses a part of this module")]
#![allow(clippy::unwrap_used, reason = "a test stops at the first failure")]

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use mothtrap::{Event, MemoryTransport, Options, Value};

pub(crate) const KEY: &str = "mts_0123456789abcdef0123456789abcdef";
/// A computer with much work needs time. No test waits for this time when it passes.
pub(crate) const LONG: Duration = Duration::from_secs(60);

/// The client and the panic hook belong to the process, so the tests of one file run one after the other.
pub(crate) fn one_at_a_time() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Options that send to a list in memory.
pub(crate) fn in_memory() -> (Options, MemoryTransport) {
    let transport = MemoryTransport::new();
    (Options::new().transport(transport.clone()), transport)
}

/// The events of a list in memory, after a flush.
pub(crate) fn sent(transport: &MemoryTransport) -> Vec<Event> {
    assert!(mothtrap::flush(LONG));
    transport.events()
}

/// The log lines of the SDK.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lines(Arc<Mutex<Vec<String>>>);

impl Lines {
    pub(crate) fn all(&self) -> Vec<String> {
        lock(&self.0).clone()
    }

    pub(crate) fn writer(&self) -> impl Fn(&str) + Send + Sync + use<> {
        let lines = self.clone();
        move |line| lock(&lines.0).push(line.to_owned())
    }
}

/// One request that the server got.
#[derive(Clone, Debug)]
pub(crate) struct Received {
    pub(crate) method: String,
    pub(crate) path: String,
    /// The names have small letters.
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) body: Vec<u8>,
    pub(crate) at: Instant,
}

impl Received {
    pub(crate) fn json(&self) -> Value {
        let mut text = String::new();
        if self
            .headers
            .get("content-encoding")
            .is_some_and(|encoding| encoding == "gzip")
        {
            flate2::read::GzDecoder::new(self.body.as_slice())
                .read_to_string(&mut text)
                .unwrap();
        } else {
            text = String::from_utf8(self.body.clone()).unwrap();
        }
        serde_json::from_str(&text).unwrap()
    }

    pub(crate) fn ids(&self) -> Vec<String> {
        let json = self.json();
        let items = json["items"].as_array().unwrap().iter();
        items.map(|item| item["id"].as_str().unwrap().to_owned()).collect()
    }

    pub(crate) fn messages(&self) -> Vec<String> {
        let json = self.json();
        let items = json["items"].as_array().unwrap().iter();
        items
            .map(|item| {
                item["data"]["message"]["formatted"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    }
}

/// An answer of the server.
#[derive(Clone, Debug, Default)]
pub(crate) struct Answer {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: String,
    delay: Duration,
    /// Closes the connection with no answer.
    is_dropped: bool,
}

impl Answer {
    pub(crate) fn error(status: u16, code: &str) -> Self {
        Self {
            status,
            body: format!(r#"{{"error": {{"code": "{code}", "message": "A test"}}}}"#),
            ..Self::default()
        }
    }

    pub(crate) fn html(status: u16) -> Self {
        Self {
            status,
            body: "<h1>A proxy</h1>".to_owned(),
            ..Self::default()
        }
    }

    pub(crate) fn dropped() -> Self {
        Self {
            is_dropped: true,
            ..Self::default()
        }
    }

    pub(crate) fn accepted() -> Self {
        Self {
            status: 202,
            body: r#"{"items": []}"#.to_owned(),
            ..Self::default()
        }
    }

    pub(crate) fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    pub(crate) fn body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    pub(crate) fn after(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

#[derive(Debug, Default)]
struct State {
    received: Vec<Received>,
    answers: VecDeque<Answer>,
}

#[derive(Clone, Debug)]
pub(crate) struct Server {
    address: SocketAddr,
    state: Arc<Mutex<State>>,
}

impl Server {
    /// Starts a server. It gives these answers in order, and then it accepts each batch.
    pub(crate) fn start(answers: impl IntoIterator<Item = Answer>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            address: listener.local_addr().unwrap(),
            state: Arc::new(Mutex::new(State {
                answers: answers.into_iter().collect(),
                ..State::default()
            })),
        };
        let state = Arc::clone(&server.state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = Arc::clone(&state);
                thread::spawn(move || serve(&stream, &state));
            }
        });
        server
    }

    pub(crate) fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// The options of an SDK that sends to this server.
    pub(crate) fn options(&self) -> Options {
        Options::new().url(self.url()).key(KEY).logger(|_| {})
    }

    pub(crate) fn received(&self) -> Vec<Received> {
        lock(&self.state).received.clone()
    }

    /// Waits for a number of requests.
    pub(crate) fn wait_for(&self, count: usize) -> Vec<Received> {
        let start = Instant::now();
        while self.received().len() < count {
            assert!(
                start.elapsed() < LONG,
                "the server got {} requests",
                self.received().len()
            );
            thread::sleep(Duration::from_millis(5));
        }
        self.received()
    }
}

fn serve(stream: &TcpStream, state: &Mutex<State>) -> Option<()> {
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok().filter(|length| *length > 0)?;
        let mut parts = line.split(' ');
        let (method, path) = (parts.next()?.to_owned(), parts.next()?.to_owned());
        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).ok()?;
            let Some((name, value)) = line.trim().split_once(": ") else {
                break;
            };
            headers.insert(name.to_ascii_lowercase(), value.to_owned());
        }
        let length = headers.get("content-length").and_then(|length| length.parse().ok());
        let mut body = vec![0; length.unwrap_or(0)];
        reader.read_exact(&mut body).ok()?;
        let answer = {
            let mut state = lock(state);
            state.received.push(Received {
                method,
                path,
                headers,
                body,
                at: Instant::now(),
            });
            state.answers.pop_front().unwrap_or_else(Answer::accepted)
        };
        thread::sleep(answer.delay);
        if answer.is_dropped {
            return None;
        }
        let mut text = format!(
            "HTTP/1.1 {} Test\r\nContent-Length: {}\r\n",
            answer.status,
            answer.body.len()
        );
        for (name, value) in &answer.headers {
            let _ = write!(text, "{name}: {value}\r\n");
        }
        let mut writer = stream;
        writer.write_all(format!("{text}\r\n{}", answer.body).as_bytes()).ok()?;
    }
}
