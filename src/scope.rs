//! The data of the app that goes into the next events: the user, the tags, the breadcrumbs and more.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fmt::{self, Display};
use std::panic::Location;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::event::{Breadcrumb, Event, EventId, Level, User, limits};
#[cfg(feature = "tower")]
use crate::request::RequestData;
use crate::{client, lock, value};

/// The errors that a scope keeps to find a repeat.
const CAPTURED: usize = 16;
/// A capture after this time is a new event.
const REPEAT: Duration = Duration::from_secs(1);

static GLOBAL: LazyLock<Scope> = LazyLock::new(Scope::new);

thread_local! {
    static CURRENT: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

/// The data that goes into the events of one job, for example of one HTTP request.
///
/// A clone is the same scope: a change in one is a change in the other. [`Scope::fork`] makes a copy.
///
/// Each thread has a current scope. An `async` task can move to another thread, and a thread runs many tasks.
/// So give each task its own scope with [`Scope::wrap`] or [`isolated`](crate::isolated). The `tower` layer
/// does it for each request.
///
/// ```
/// use mothtrap::Scope;
///
/// let scope = Scope::new();
/// scope.set_tag("queue", "emails");
/// scope.run(|| {
///     // An event in here has the tag.
///     mothtrap::capture_message("The mail server is slow", mothtrap::Level::Warning);
/// });
/// ```
#[derive(Clone, Default)]
pub struct Scope {
    data: Arc<Mutex<Data>>,
}

/// The user of a scope. A removed user also hides the user of the global scope.
#[derive(Clone, Debug, Default)]
enum ScopeUser {
    #[default]
    NotSet,
    Removed,
    Set(User),
}

#[derive(Clone, Default)]
struct Data {
    user: ScopeUser,
    tags: BTreeMap<String, String>,
    contexts: Map<String, Value>,
    extra: Map<String, Value>,
    fingerprint: Vec<String>,
    transaction: Option<String>,
    level: Option<Level>,
    breadcrumbs: VecDeque<Breadcrumb>,
    #[cfg(feature = "tower")]
    request: Option<Arc<RequestData>>,
    /// A copy of the scope has the same id and the same list, so the original knows about an event of the copy.
    last_event_id: Arc<Mutex<Option<EventId>>>,
    captured: Arc<Mutex<VecDeque<Captured>>>,
}

/// A place in the code of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) file: Cow<'static, str>,
    pub(crate) line: u32,
    pub(crate) column: Option<u32>,
}

impl From<&'static Location<'static>> for Place {
    fn from(location: &'static Location<'static>) -> Self {
        Self {
            file: location.file().into(),
            line: location.line(),
            column: Some(location.column()),
        }
    }
}

/// What makes an error the same error: its address, its type and its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    pub(crate) address: usize,
    pub(crate) text: u64,
}

struct Captured {
    identity: Identity,
    place: Place,
    at: Instant,
}

impl fmt::Debug for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The data can be private, and a log of the app can have this text.
        f.debug_struct("Scope").finish_non_exhaustive()
    }
}

impl Scope {
    /// A clean scope.
    pub fn new() -> Self {
        Self::default()
    }

    /// The current scope of this thread, or of the task that runs now.
    pub fn current() -> Self {
        CURRENT
            .try_with(|current| {
                let mut current = current.try_borrow_mut().ok()?;
                Some(current.get_or_insert_with(Self::new).clone())
            })
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// The scope of the whole process. Its data goes into each event.
    pub fn global() -> Self {
        GLOBAL.clone()
    }

    /// A copy of the scope. A change in the copy does not change this scope.
    #[must_use]
    pub fn fork(&self) -> Self {
        let data = lock(&self.data).clone();
        Self {
            data: Arc::new(Mutex::new(data)),
        }
    }

    /// Runs a closure with this scope as the current one.
    pub fn run<T>(&self, work: impl FnOnce() -> T) -> T {
        let _entered = self.enter();
        work()
    }

    /// Runs a future with this scope as the current one, on each thread that polls it.
    ///
    /// ```
    /// # async fn send_mail() {}
    /// # async fn job() {
    /// let scope = mothtrap::Scope::new();
    /// scope.set_tag("job", "send_mail");
    /// scope.wrap(send_mail()).await;
    /// # }
    /// ```
    pub fn wrap<F: Future>(&self, future: F) -> Scoped<F> {
        Scoped {
            scope: self.clone(),
            future: Box::pin(future),
        }
    }

    /// Makes this scope the current one until the drop of the result.
    pub(crate) fn enter(&self) -> Entered {
        let before = CURRENT.try_with(|current| current.try_borrow_mut().ok()?.replace(self.clone()));
        Entered {
            before: before.ok().flatten(),
        }
    }

    /// Sets the user. `None` removes it.
    pub fn set_user(&self, user: impl Into<Option<User>>) {
        lock(&self.data).user = user.into().map_or(ScopeUser::Removed, ScopeUser::Set);
    }

    /// Sets a tag: a short text for the search. A key has at most 64 characters, and a value has at most 200.
    pub fn set_tag(&self, key: impl Into<String>, value: impl Display) {
        let key = key.into();
        let text = value::display(&value, limits::TAG_VALUE).unwrap_or_default();
        let mut data = lock(&self.data);
        if data.tags.len() < limits::TAGS || data.tags.contains_key(&key) {
            data.tags.insert(key, text);
        }
    }

    /// Removes a tag.
    pub fn remove_tag(&self, key: &str) {
        lock(&self.data).tags.remove(key);
    }

    /// Sets a group of data with a name. The value is a struct or a map.
    pub fn set_context(&self, name: impl Into<String>, context: impl Serialize) {
        let context = value::serialize_object(&context, value::FIELD_DEPTH);
        insert(&mut lock(&self.data).contexts, name.into(), context.into());
    }

    /// Removes a context.
    pub fn remove_context(&self, name: &str) {
        lock(&self.data).contexts.remove(name);
    }

    /// Sets a value with a name.
    pub fn set_extra(&self, key: impl Into<String>, value: impl Serialize) {
        let value = value::serialize(&value, value::FIELD_DEPTH);
        insert(&mut lock(&self.data).extra, key.into(), value);
    }

    /// Sets the group of the events. `{{ default }}` is the group that the server makes. An empty list removes the
    /// fingerprint.
    pub fn set_fingerprint(&self, parts: impl IntoIterator<Item = impl Into<String>>) {
        let parts = parts.into_iter().map(Into::into).collect();
        lock(&self.data).fingerprint = parts;
    }

    /// Sets the name of the operation, for example `POST /orders/{id}`. An empty text removes it.
    pub fn set_transaction(&self, name: impl Into<String>) {
        lock(&self.data).transaction = Some(name.into()).filter(|name| !name.is_empty());
    }

    /// Sets the level of the events. `None` removes it.
    pub fn set_level(&self, level: impl Into<Option<Level>>) {
        lock(&self.data).level = level.into();
    }

    /// Adds a step before an event.
    pub fn add_breadcrumb(&self, breadcrumb: Breadcrumb) {
        if let Some(client) = client::current() {
            client.add_breadcrumb(self, breadcrumb);
        }
    }

    /// Removes all the data.
    pub fn clear(&self) {
        *lock(&self.data) = Data::default();
    }

    pub(crate) fn push_breadcrumb(&self, breadcrumb: Breadcrumb, maximum: usize) {
        let mut data = lock(&self.data);
        data.breadcrumbs.push_back(breadcrumb);
        while data.breadcrumbs.len() > maximum {
            data.breadcrumbs.pop_front();
        }
    }

    #[cfg(feature = "tower")]
    pub(crate) fn set_request(&self, request: RequestData) {
        lock(&self.data).request = Some(Arc::new(request));
    }

    pub(crate) fn last_event_id(&self) -> Option<EventId> {
        let last = Arc::clone(&lock(&self.data).last_event_id);
        *lock(&last)
    }

    pub(crate) fn set_last_event_id(&self, id: EventId) {
        let last = Arc::clone(&lock(&self.data).last_event_id);
        *lock(&last) = Some(id);
    }

    /// The transaction of the next event.
    pub(crate) fn transaction(&self) -> Option<String> {
        let own = lock(&self.data).transaction.clone();
        own.or_else(|| lock(&GLOBAL.data).transaction.clone())
    }

    /// The level of the next event, if the app set one.
    pub(crate) fn level(&self) -> Option<Level> {
        let own = lock(&self.data).level;
        own.or_else(|| lock(&GLOBAL.data).level)
    }

    /// True when this scope captured the error less than 1 second before, at another place in the code.
    ///
    /// The app often captures an error and also logs it. An error in a loop can have the same address each time,
    /// so the same place tells about a new error.
    pub(crate) fn is_repeat(&self, chain: &[Identity], place: &Place, now: Instant) -> bool {
        let captured = Arc::clone(&lock(&self.data).captured);
        let captured = lock(&captured);
        captured.iter().any(|item| {
            chain.contains(&item.identity) && item.place != *place && now.saturating_duration_since(item.at) < REPEAT
        })
    }

    pub(crate) fn note_capture(&self, identity: Identity, place: Place, now: Instant) {
        let captured = Arc::clone(&lock(&self.data).captured);
        let mut captured = lock(&captured);
        captured.retain(|item| now.saturating_duration_since(item.at) < REPEAT);
        if captured.len() >= CAPTURED {
            captured.pop_front();
        }
        captured.push_back(Captured {
            identity,
            place,
            at: now,
        });
    }

    /// Writes the data of this scope and of the global scope into an event. The values of the event win, and then
    /// the values of this scope.
    pub(crate) fn apply(&self, event: &mut Event, max_breadcrumbs: usize, send_ip: bool) {
        let mut user = ScopeUser::NotSet;
        #[cfg_attr(
            not(feature = "tower"),
            expect(unused_mut, reason = "only the `tower` layer has a request")
        )]
        let mut ip_address: Option<String> = None;
        let mut breadcrumbs = VecDeque::new();
        if let Some(level) = self.level() {
            event.level = level;
        }
        let is_global = Arc::ptr_eq(&self.data, &GLOBAL.data);
        let scopes = [Some(self), (!is_global).then_some(&*GLOBAL)];
        for scope in scopes.into_iter().flatten() {
            let data = lock(&scope.data);
            fill(&mut event.tags, &data.tags);
            fill(&mut event.contexts, &data.contexts);
            fill(&mut event.extra, &data.extra);
            if event.fingerprint.is_empty() {
                event.fingerprint.clone_from(&data.fingerprint);
            }
            if event.transaction.is_none() {
                event.transaction.clone_from(&data.transaction);
            }
            if matches!(user, ScopeUser::NotSet) {
                user.clone_from(&data.user);
            }
            #[cfg(feature = "tower")]
            if let Some(found) = &data.request {
                event.request.get_or_insert_with(|| found.request());
                event.trace = event.trace.take().or_else(|| found.trace.clone());
                ip_address = ip_address.or_else(|| found.ip_address.clone());
            }
            let left = max_breadcrumbs.saturating_sub(breadcrumbs.len());
            for breadcrumb in data.breadcrumbs.iter().rev().take(left) {
                breadcrumbs.push_front(breadcrumb.clone());
            }
        }
        if event.user.is_none()
            && let ScopeUser::Set(user) = user
        {
            event.user = Some(user);
        }
        if send_ip && ip_address.is_some() {
            let user = event.user.get_or_insert_with(User::default);
            user.ip_address = user.ip_address.take().or(ip_address);
        }
        if event.breadcrumbs.is_empty() {
            event.breadcrumbs = breadcrumbs.into();
        }
    }
}

/// Adds a value. A full map takes only a key that it has.
fn insert(map: &mut Map<String, Value>, key: String, value: Value) {
    if map.len() < value::KEYS || map.contains_key(&key) {
        map.insert(key, value);
    }
}

/// Adds the entries whose key is not in the target.
fn fill<'a, T, M>(target: &mut M, source: &'a M)
where
    M: Extend<(String, T)> + Contains,
    &'a M: IntoIterator<Item = (&'a String, &'a T)>,
    T: Clone + 'a,
{
    let missing: Vec<_> = source
        .into_iter()
        .filter(|(key, _)| !target.contains(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    target.extend(missing);
}

trait Contains {
    fn contains(&self, key: &str) -> bool;
}

impl Contains for Map<String, Value> {
    fn contains(&self, key: &str) -> bool {
        self.contains_key(key)
    }
}

impl Contains for BTreeMap<String, String> {
    fn contains(&self, key: &str) -> bool {
        self.contains_key(key)
    }
}

/// Puts the scope from before back at its drop.
#[must_use]
pub(crate) struct Entered {
    before: Option<Scope>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        // The thread can end, and then it has no current scope.
        let _ = CURRENT.try_with(|current| {
            if let Ok(mut current) = current.try_borrow_mut() {
                *current = self.before.take();
            }
        });
    }
}

/// A future with its own scope. [`Scope::wrap`] and [`isolated`](crate::isolated) make it.
#[must_use = "a future does nothing until you await it"]
pub struct Scoped<F> {
    scope: Scope,
    future: Pin<Box<F>>,
}

impl<F> fmt::Debug for Scoped<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scoped").finish_non_exhaustive()
    }
}

impl<F: Future> Future for Scoped<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let _entered = self.scope.enter();
        let _task = in_task();
        self.future.as_mut().poll(context)
    }
}

thread_local! {
    static TASKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Marks that this thread polls a task with a scope. A runtime usually catches a panic in it.
pub(crate) struct InTask;

pub(crate) fn in_task() -> InTask {
    let _ = TASKS.try_with(|tasks| tasks.set(tasks.get() + 1));
    InTask
}

pub(crate) fn is_in_task() -> bool {
    TASKS.try_with(|tasks| tasks.get() > 0).unwrap_or(false)
}

impl Drop for InTask {
    fn drop(&mut self) {
        let _ = TASKS.try_with(|tasks| tasks.set(tasks.get().saturating_sub(1)));
    }
}

#[cfg(test)]
mod tests {
    use std::task::Waker;

    use serde_json::json;

    use super::*;

    fn applied(scope: &Scope) -> Event {
        let mut event = Event::new(Level::Error);
        scope.apply(&mut event, 50, true);
        event
    }

    fn place(line: u32) -> Place {
        Place {
            file: "src/a.rs".into(),
            line,
            column: None,
        }
    }

    #[test]
    fn the_data_goes_into_the_event() {
        let scope = Scope::new();
        scope.set_user(User::new(42).email("ana@example.com"));
        scope.set_tag("retry", true);
        scope.set_tag("gone", 1);
        scope.remove_tag("gone");
        scope.set_context("order", json!({"id": 7}));
        scope.set_context("number", 7);
        scope.set_extra("cart", [1, 2]);
        scope.set_fingerprint(["{{ default }}", "eu"]);
        scope.set_transaction("POST /orders");
        scope.set_level(Level::Critical);
        scope.push_breadcrumb(Breadcrumb::new("a"), 2);
        scope.push_breadcrumb(Breadcrumb::new("b"), 2);
        scope.push_breadcrumb(Breadcrumb::new("c"), 2);
        let event = applied(&scope);
        assert_eq!(event.user.unwrap().id.as_deref(), Some("42"));
        assert_eq!(event.tags, BTreeMap::from([("retry".into(), "true".into())]));
        assert_eq!(
            Value::from(event.contexts),
            json!({"order": {"id": 7}, "number": {"value": 7}})
        );
        assert_eq!(event.extra["cart"], json!([1, 2]));
        assert_eq!(event.fingerprint, ["{{ default }}", "eu"]);
        assert_eq!(event.transaction.as_deref(), Some("POST /orders"));
        assert_eq!(event.level, Level::Critical);
        let texts: Vec<_> = event
            .breadcrumbs
            .iter()
            .filter_map(|item| item.message.as_deref())
            .collect();
        assert_eq!(texts, ["b", "c"]);
        scope.clear();
        let event = applied(&scope);
        assert!(event.user.is_none() && event.tags.is_empty() && event.breadcrumbs.is_empty());
        assert_eq!(event.level, Level::Error);
    }

    #[test]
    fn the_values_of_the_event_win() {
        let scope = Scope::new();
        scope.set_tag("a", "scope");
        scope.set_tag("b", "scope");
        scope.set_transaction("scope");
        let mut event = Event::new(Level::Info);
        event.tags.insert("a".into(), "event".into());
        event.transaction = Some("event".into());
        scope.apply(&mut event, 50, true);
        assert_eq!((event.tags["a"].as_str(), event.tags["b"].as_str()), ("event", "scope"));
        assert_eq!(event.transaction.as_deref(), Some("event"));
    }

    #[test]
    fn a_fork_is_a_copy_and_a_clone_is_the_same_scope() {
        let scope = Scope::new();
        scope.set_tag("a", 1);
        let (fork, clone) = (scope.fork(), scope.clone());
        fork.set_tag("b", 1);
        clone.set_tag("c", 1);
        let keys = |scope: &Scope| applied(scope).tags.into_keys().collect::<String>();
        assert_eq!((keys(&scope), keys(&fork)), ("ac".to_owned(), "ab".to_owned()));
    }

    #[test]
    fn the_current_scope_comes_back_after_run_also_after_a_panic() {
        let outer = Scope::new();
        outer.run(|| {
            Scope::current().set_tag("a", "outer");
            let inner = Scope::new();
            inner.run(|| Scope::current().set_tag("a", "inner"));
            assert_eq!(applied(&inner).tags["a"], "inner");
            let _ = crate::busy::guarded(|| inner.run(|| panic!("a test panic")));
            assert_eq!(applied(&Scope::current()).tags["a"], "outer");
        });
    }

    #[test]
    fn a_future_has_its_scope_at_each_poll() {
        let scope = Scope::new();
        let mut polls = 0;
        let future = std::future::poll_fn(move |_| {
            polls += 1;
            Scope::current().set_tag(format!("poll-{polls}"), is_in_task());
            if polls == 2 { Poll::Ready(()) } else { Poll::Pending }
        });
        let mut future = scope.wrap(future);
        let mut context = Context::from_waker(Waker::noop());
        assert!(Pin::new(&mut future).poll(&mut context).is_pending());
        let future = std::thread::spawn(move || {
            let mut context = Context::from_waker(Waker::noop());
            assert!(Pin::new(&mut future).poll(&mut context).is_ready());
            assert!(applied(&Scope::current()).tags.is_empty() && !is_in_task());
        });
        future.join().unwrap();
        let tags = applied(&scope).tags;
        assert_eq!((tags["poll-1"].as_str(), tags["poll-2"].as_str()), ("true", "true"));
    }

    #[cfg(feature = "tower")]
    #[test]
    fn the_address_of_the_client_goes_into_the_user() {
        let scope = Scope::new();
        scope.set_user(User::new(1));
        let mut request = RequestData::default();
        request.ip_address = Some("203.0.113.7".into());
        scope.set_request(request);
        assert_eq!(applied(&scope).user.unwrap().ip_address.as_deref(), Some("203.0.113.7"));
        let mut event = Event::new(Level::Error);
        scope.apply(&mut event, 50, false);
        assert_eq!(event.user.unwrap().ip_address, None);
        scope.set_user(User::new(1).ip_address("198.51.100.1"));
        assert_eq!(
            applied(&scope).user.unwrap().ip_address.as_deref(),
            Some("198.51.100.1")
        );
        scope.set_user(None);
        let user = applied(&scope).user.unwrap();
        assert_eq!((user.id, user.ip_address.as_deref()), (None, Some("203.0.113.7")));
    }

    #[test]
    fn a_repeat_is_the_same_error_at_another_place_in_the_same_second() {
        let scope = Scope::new();
        let (error, other) = (Identity { address: 1, text: 1 }, Identity { address: 1, text: 2 });
        let now = Instant::now();
        assert!(!scope.is_repeat(&[error], &place(1), now));
        scope.note_capture(error, place(1), now);
        assert!(scope.is_repeat(&[error], &place(2), now));
        assert!(
            scope.is_repeat(&[other, error], &place(2), now),
            "the error has a wrapper now"
        );
        assert!(scope.fork().is_repeat(&[error], &place(2), now));
        assert!(!scope.is_repeat(&[error], &place(1), now), "a loop");
        assert!(!scope.is_repeat(&[other], &place(2), now));
        assert!(!scope.is_repeat(&[error], &place(2), now + REPEAT));
        assert!(!Scope::new().is_repeat(&[error], &place(2), now));
    }

    #[test]
    fn a_full_scope_takes_no_more_keys() {
        let scope = Scope::new();
        for index in 0..300 {
            scope.set_tag(format!("tag-{index:03}"), index);
            scope.set_extra(format!("extra-{index:03}"), index);
        }
        scope.set_tag("tag-000", "new");
        let event = applied(&scope);
        assert_eq!((event.tags.len(), event.extra.len()), (limits::TAGS, value::KEYS));
        assert_eq!(event.tags["tag-000"], "new");
    }

    #[test]
    fn the_debug_output_has_no_data() {
        let scope = Scope::new();
        scope.set_user(User::new("ana"));
        assert_eq!(format!("{scope:?}"), "Scope { .. }");
    }
}
