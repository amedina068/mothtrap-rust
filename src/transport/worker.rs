//! The queue and the thread of the SDK.
//!
//! The thread sends a batch at 50 events, at 1 MiB of JSON, 5 seconds after the first event, or at a flush
//! (`PROTOCOL.md`, section 2). The limits of the queue include the batch that the thread sends now.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::Transport;
use super::sender::{Item, Sender};
use super::state::State;
use crate::busy::{Mark, guarded};
use crate::event::{Event, EventId};
use crate::lock;
use crate::logger::{Logger, events};
use crate::render::Renderer;
use crate::stack::Stack;

const BATCH_ITEMS: usize = 50;
const BATCH_BYTES: usize = 1024 * 1024;
const BATCH_TIME: Duration = Duration::from_secs(5);
/// The time that the end of a process adds for the slow work before the send. The first stack trace of a process
/// reads the debug information of the program, which can take 2 seconds (`PROTOCOL.md`, section 2).
const PREPARE_TIME: Duration = Duration::from_secs(3);

/// The longest wait for the queue.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Wait {
    /// The time that counts only while the thread prepares events.
    prepare: Duration,
    /// The time for all the rest, for example the send.
    send: Duration,
}

impl Wait {
    /// A time that the app gives. It includes all the work.
    pub(crate) fn exact(time: Duration) -> Self {
        Self {
            prepare: Duration::ZERO,
            send: time,
        }
    }

    /// The wait at the end of a process. With `Duration::ZERO`, there is no wait.
    pub(crate) fn at_the_end(shutdown_timeout: Duration) -> Self {
        Self {
            prepare: if shutdown_timeout.is_zero() {
                Duration::ZERO
            } else {
                PREPARE_TIME
            },
            send: shutdown_timeout,
        }
    }

    /// The part of the wait that the time counts against now.
    fn part(&mut self, is_sending: bool) -> &mut Duration {
        if is_sending || self.prepare.is_zero() {
            &mut self.send
        } else {
            &mut self.prepare
        }
    }
}

/// An event before the slow work: the names of the frames, the scrubber and `before_send`.
#[derive(Debug)]
pub(crate) struct Job {
    pub(crate) id: EventId,
    pub(crate) event: Box<Event>,
    pub(crate) stack: Option<Stack>,
    /// The bytes that the queue counts.
    pub(crate) size: usize,
}

/// Where the events go.
#[expect(clippy::large_enum_variant, reason = "a client has one output")]
pub(crate) enum Output {
    Server(Sender),
    Custom(Arc<dyn Transport>),
}

/// The queue, which the threads of the app and the thread of the SDK share.
pub(super) struct Shared {
    queue: Mutex<Queue>,
    /// The thread of the SDK waits for work.
    work: Condvar,
    /// A flush waits for the end of the work.
    done: Condvar,
}

#[derive(Default)]
#[expect(clippy::struct_excessive_bools, reason = "each flag changes alone")]
struct Queue {
    jobs: VecDeque<Job>,
    /// The events in `jobs` and in the batch of the thread.
    pending: usize,
    pending_bytes: usize,
    /// The number of the events that the queue took, and of the events whose work ended.
    submitted: u64,
    finished: u64,
    /// The thread sends its batch at once, until `finished` has this number.
    flush_until: u64,
    /// The events since the last batch that Mothtrap took. It includes the events that the SDK dropped.
    unsent: usize,
    /// The cause of the last failed send.
    cause: Option<String>,
    is_running: bool,
    /// The thread sends a batch, or waits between two requests. If not, it prepares the events.
    is_sending: bool,
    is_closing: bool,
    is_stopped: bool,
}

enum Next {
    Job(Job),
    Send,
    Stop,
}

impl Shared {
    fn wait_for_work<'a>(&self, queue: MutexGuard<'a, Queue>, until: Option<Instant>) -> MutexGuard<'a, Queue> {
        let Some(until) = until else {
            return self.work.wait(queue).unwrap_or_else(PoisonError::into_inner);
        };
        let left = until.saturating_duration_since(Instant::now());
        let result = self.work.wait_timeout(queue, left);
        result.unwrap_or_else(PoisonError::into_inner).0
    }

    /// Waits for the next step. `until` is the end of the time of the batch, or `None` for an empty batch.
    fn next(&self, until: Option<Instant>) -> Next {
        let mut queue = lock(&self.queue);
        loop {
            if queue.is_stopped {
                return Next::Stop;
            }
            if let Some(job) = queue.jobs.pop_front() {
                return Next::Job(job);
            }
            match until {
                Some(until) => {
                    let is_flush = queue.is_closing || queue.finished < queue.flush_until;
                    if is_flush || Instant::now() >= until {
                        return Next::Send;
                    }
                }
                None if queue.is_closing => return Next::Stop,
                None => {}
            }
            queue = self.wait_for_work(queue, until);
        }
    }

    /// Waits between two requests. The end of the time of `close` also ends the wait.
    pub(super) fn wait(&self, time: Duration) {
        let until = Instant::now() + time;
        let mut queue = lock(&self.queue);
        while !queue.is_stopped && Instant::now() < until {
            queue = self.wait_for_work(queue, Some(until));
        }
    }

    pub(super) fn is_stopped(&self) -> bool {
        lock(&self.queue).is_stopped
    }

    pub(super) fn is_closing(&self) -> bool {
        lock(&self.queue).is_closing
    }

    pub(super) fn set_cause(&self, cause: Option<&str>) {
        lock(&self.queue).cause = cause.map(str::to_owned);
    }

    /// Drops the events that wait, because the SDK never sends old events after a pause. Returns their number.
    pub(super) fn drop_waiting(&self) -> usize {
        let mut queue = lock(&self.queue);
        let jobs = std::mem::take(&mut queue.jobs);
        let size = jobs.iter().map(|job| job.size).sum();
        queue.finish(jobs.len(), size);
        drop(queue);
        self.done.notify_all();
        jobs.len()
    }

    /// Starts the send. The end of the send is `finish`.
    fn start_send(&self) {
        lock(&self.queue).is_sending = true;
        self.done.notify_all();
    }

    fn finish(&self, count: usize, size: usize, taken: usize) {
        let mut queue = lock(&self.queue);
        queue.is_sending = false;
        queue.finish(count, size);
        if taken > 0 {
            // Mothtrap is back. The log already has a line for each older loss.
            queue.unsent = queue.pending + count.saturating_sub(taken);
        }
        drop(queue);
        self.done.notify_all();
    }

    /// Ends the work of an event that `before_send` dropped.
    fn forget(&self, size: usize) {
        let mut queue = lock(&self.queue);
        queue.finish(1, size);
        queue.unsent = queue.unsent.saturating_sub(1);
        drop(queue);
        self.done.notify_all();
    }
}

impl Queue {
    fn finish(&mut self, count: usize, size: usize) {
        self.pending = self.pending.saturating_sub(count);
        self.pending_bytes = self.pending_bytes.saturating_sub(size);
        self.finished += count as u64;
    }
}

/// What the thread needs. The thread keeps the lock for its full life.
struct Machine {
    renderer: Renderer,
    output: Arc<Output>,
    logger: Logger,
}

/// The queue of one client.
pub(crate) struct Worker {
    shared: Arc<Shared>,
    machine: Arc<Mutex<Machine>>,
    output: Arc<Output>,
    state: Arc<State>,
    logger: Logger,
    max_items: usize,
    max_bytes: usize,
}

impl fmt::Debug for Worker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Worker").finish_non_exhaustive()
    }
}

impl Worker {
    pub(crate) fn new(
        renderer: Renderer,
        output: Output,
        state: Arc<State>,
        logger: Logger,
        max_items: usize,
        max_bytes: usize,
    ) -> Self {
        let output = Arc::new(output);
        Self {
            shared: Arc::new(Shared {
                queue: Mutex::default(),
                work: Condvar::new(),
                done: Condvar::new(),
            }),
            machine: Arc::new(Mutex::new(Machine {
                renderer,
                output: Arc::clone(&output),
                logger: logger.clone(),
            })),
            output,
            state,
            logger,
            max_items,
            max_bytes,
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        let queue = lock(&self.shared.queue);
        queue.pending >= self.max_items || queue.pending_bytes >= self.max_bytes
    }

    /// Counts an event that the SDK dropped before the queue.
    pub(crate) fn count_unsent(&self) {
        lock(&self.shared.queue).unsent += 1;
    }

    /// Counts an event that the full queue did not take.
    pub(crate) fn refuse(&self) {
        self.count_unsent();
        self.logger
            .debug(|| "The queue of the SDK is full. The SDK dropped the event.".to_owned());
    }

    /// Adds an event to the queue. It never waits for the network.
    pub(crate) fn submit(&self, job: Job) -> bool {
        let mut queue = lock(&self.shared.queue);
        if queue.is_closing {
            queue.unsent += 1;
            return false;
        }
        // An empty queue takes an event of each size.
        let is_full =
            queue.pending >= self.max_items || (queue.pending > 0 && queue.pending_bytes + job.size > self.max_bytes);
        if is_full {
            drop(queue);
            self.refuse();
            return false;
        }
        if !queue.is_running {
            if let Err(error) = self.start() {
                queue.unsent += 1;
                queue.cause = Some(format!("that the SDK cannot start its thread: {error}"));
                drop(queue);
                self.logger.problem(&format!(
                    "The SDK cannot start its thread, so it sends no events. The cause is: {error}."
                ));
                return false;
            }
            queue.is_running = true;
        }
        queue.pending += 1;
        queue.pending_bytes += job.size;
        queue.submitted += 1;
        queue.unsent += 1;
        queue.jobs.push_back(job);
        drop(queue);
        self.shared.work.notify_one();
        true
    }

    /// Starts the thread at the first event, so an app with no error has no thread of the SDK.
    fn start(&self) -> std::io::Result<()> {
        let (shared, machine) = (Arc::clone(&self.shared), Arc::clone(&self.machine));
        thread::Builder::new()
            .name("mothtrap".to_owned())
            .spawn(move || run(&shared, &mut lock(&machine)))
            .map(drop)
    }

    /// Sends the events of the queue now. Returns false when the time is over.
    pub(crate) fn flush(&self, wait: Wait) -> bool {
        let mut queue = lock(&self.shared.queue);
        let target = queue.submitted;
        queue.flush_until = queue.flush_until.max(target);
        drop(queue);
        self.shared.work.notify_all();
        self.wait_until(wait, |queue| queue.finished >= target)
    }

    fn wait_until(&self, mut wait: Wait, is_done: impl Fn(&Queue) -> bool) -> bool {
        let mut start = Instant::now();
        let mut queue = lock(&self.shared.queue);
        while !is_done(&queue) {
            let left = wait.part(queue.is_sending);
            if left.is_zero() {
                return false;
            }
            let result = self.shared.done.wait_timeout(queue, (*left).min(BATCH_TIME));
            queue = result.unwrap_or_else(PoisonError::into_inner).0;
            let now = Instant::now();
            *left = left.saturating_sub(now - start);
            start = now;
        }
        true
    }

    /// Sends the events of the queue, then stops the thread. During an outage pause it does not wait, because the
    /// SDK sends nothing. The events that did not go out give one line in the log.
    pub(crate) fn close(&self, wait: Wait) -> bool {
        let mut queue = lock(&self.shared.queue);
        if queue.is_stopped {
            return queue.pending == 0;
        }
        queue.is_closing = true;
        drop(queue);
        self.shared.work.notify_all();
        let wait = if self.state.is_paused() {
            Wait::exact(Duration::ZERO)
        } else {
            wait
        };
        let is_done = self.wait_until(wait, |queue| queue.pending == 0);
        let mut queue = lock(&self.shared.queue);
        queue.is_stopped = true;
        let count = std::mem::take(&mut queue.unsent);
        let cause = queue.cause.take();
        drop(queue);
        self.shared.work.notify_all();
        if count > 0 {
            self.report(count, cause.as_deref());
        }
        is_done
    }

    fn report(&self, count: usize, cause: Option<&str>) {
        let target = match &*self.output {
            Output::Server(sender) => format!(" to {}", sender.host()),
            Output::Custom(_) => String::new(),
        };
        self.logger.event(&format!(
            "The SDK stopped before it sent {}{target}. The cause is {}. The SDK does not send them later.",
            events(count),
            cause.unwrap_or("that the send did not end in time"),
        ));
    }
}

#[derive(Default)]
struct Batch {
    items: Vec<Item>,
    /// The bytes that the queue counts for the items.
    size: usize,
    json: usize,
    until: Option<Instant>,
}

/// The work of the thread.
fn run(shared: &Shared, machine: &mut Machine) {
    // The mark stays for the life of the thread. So a log line of the HTTP client never becomes an event.
    let _mark = Mark::set();
    let mut batch = Batch::default();
    loop {
        match shared.next(batch.until) {
            Next::Job(job) => {
                let size = job.size;
                let Some((id, event, json)) = machine.renderer.render(job) else {
                    shared.forget(size);
                    continue;
                };
                match &*machine.output {
                    Output::Custom(transport) => {
                        shared.start_send();
                        let is_sent = guarded(|| transport.send(id, &event)).is_some();
                        if !is_sent {
                            machine
                                .logger
                                .problem("The transport of the app panicked. The SDK dropped the event.");
                        }
                        shared.finish(1, size, usize::from(is_sent));
                    }
                    Output::Server(sender) => {
                        batch.until.get_or_insert_with(|| Instant::now() + BATCH_TIME);
                        batch.size += size;
                        batch.json += json.len();
                        batch.items.push(Item { id, json });
                        if batch.items.len() >= BATCH_ITEMS || batch.json >= BATCH_BYTES {
                            send(shared, sender, &machine.logger, &mut batch);
                        }
                    }
                }
            }
            Next::Send => {
                if let Output::Server(sender) = &*machine.output {
                    send(shared, sender, &machine.logger, &mut batch);
                }
            }
            Next::Stop => return,
        }
    }
}

fn send(shared: &Shared, sender: &Sender, logger: &Logger, batch: &mut Batch) {
    let batch = std::mem::take(batch);
    shared.start_send();
    let taken = guarded(|| sender.send(&batch.items, shared)).unwrap_or_else(|| {
        logger.problem("The send stopped because of an error in the SDK. The SDK dropped the events.");
        0
    });
    shared.finish(batch.items.len(), batch.size, taken);
}
