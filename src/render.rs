//! Completes an event on the thread of the SDK: the frames, the data of the server, the scrubber and `before_send`.

use std::fmt;

use serde_json::{Value, json};

use crate::busy::guarded;
use crate::event::{Event, EventId};
use crate::limit::{fit, limit};
use crate::logger::Logger;
use crate::options::Options;
use crate::scrub::{FILTERED, Scrubber};
use crate::source::Sources;
use crate::stack::Stack;
use crate::transport::Job;
use crate::value::MARGIN;

/// Makes the JSON of the events of one client.
pub(crate) struct Renderer {
    options: Options,
    logger: Logger,
    scrubber: Option<Scrubber>,
    sources: Sources,
    runtime: Value,
    os: Value,
}

impl fmt::Debug for Renderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Renderer").finish_non_exhaustive()
    }
}

impl Renderer {
    pub(crate) fn new(options: &Options, logger: Logger) -> Self {
        Self {
            options: options.clone(),
            logger,
            scrubber: options
                .scrub
                .then(|| Scrubber::new(&options.scrub_fields, &options.scrub_allow)),
            sources: Sources::new(options),
            runtime: json!({"name": "rustc", "version": env!("MOTHTRAP_RUSTC_VERSION")}),
            os: os(),
        }
    }

    /// The event and its JSON, or `None` when the event does not go out.
    pub(crate) fn render(&mut self, job: Job) -> Option<(EventId, Event, Vec<u8>)> {
        let mut event = *job.event;
        if let Some(stack) = job.stack {
            self.add_frames(&mut event, stack);
        }
        self.complete(&mut event);
        limit(&mut event, MARGIN);
        if let Some(scrubber) = &self.scrubber
            && guarded(|| scrubber.scrub(&mut event)).is_none()
        {
            hide_all(&mut event);
            self.logger
                .problem("The scrubber stopped, so the SDK sent the event with no text.");
        }
        limit(&mut event, 0);
        if let Some(before_send) = &self.options.before_send {
            let Some(result) = guarded(|| before_send(event)) else {
                self.logger
                    .problem("The function before_send panicked. The SDK dropped the event.");
                return None;
            };
            let Some(changed) = result else {
                self.logger.lost(1, "the function before_send");
                return None;
            };
            event = changed;
            limit(&mut event, 0);
        }
        let Some(json) = fit(&mut event) else {
            self.logger
                .problem("The SDK dropped an event that was larger than 1 MiB after it removed optional data.");
            return None;
        };
        Some((job.id, event, json))
    }

    fn add_frames(&mut self, event: &mut Event, stack: Stack) {
        let sources = &mut self.sources;
        let Some(frames) = guarded(|| sources.complete(stack.resolve())) else {
            self.logger.problem("The SDK cannot read the stack of an event.");
            return;
        };
        if frames.is_empty() {
            return;
        }
        match event.exceptions.first_mut() {
            Some(exception) => exception.frames = frames,
            None => event.stacktrace.get_or_insert_default().frames = frames,
        }
    }

    /// Adds the data that is the same for all the events. The values of the event win.
    fn complete(&self, event: &mut Event) {
        let options = &self.options;
        let pairs = [
            (&mut event.environment, &options.environment),
            (&mut event.release, &options.release),
            (&mut event.dist, &options.dist),
            (&mut event.server_name, &options.server_name),
        ];
        for (target, value) in pairs {
            if target.is_none() {
                target.clone_from(value);
            }
        }
        for (key, value) in &options.tags {
            event.tags.entry(key.clone()).or_insert_with(|| value.clone());
        }
        for (name, context) in [("runtime", &self.runtime), ("os", &self.os)] {
            if !event.contexts.contains_key(name) {
                event.contexts.insert(name.to_owned(), context.clone());
            }
        }
    }
}

/// The name and the version of the operating system.
fn os() -> Value {
    let name = match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        other => other,
    };
    let version = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    match version.trim() {
        "" => json!({"name": name, "arch": std::env::consts::ARCH}),
        version => json!({"name": name, "version": version, "arch": std::env::consts::ARCH}),
    }
}

/// Removes each text that can have a secret, because the scrubber did not end its work.
fn hide_all(event: &mut Event) {
    let hide = |text: &mut Option<String>| {
        if text.is_some() {
            *text = Some(FILTERED.to_owned());
        }
    };
    if let Some(message) = &mut event.message {
        *message = crate::Message::new(FILTERED);
    }
    for exception in &mut event.exceptions {
        hide(&mut exception.message);
        if let Some(mechanism) = &mut exception.mechanism {
            mechanism.data.clear();
        }
    }
    for frame in event.frames_mut() {
        frame.context = None;
        frame.vars.clear();
    }
    hide(&mut event.transaction);
    event.breadcrumbs.clear();
    event.user = None;
    event.request = None;
    event.extra.clear();
    event.tags.clear();
    event.contexts.retain(|name, _| name == "runtime" || name == "os");
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::logger::tests::memory;
    use crate::scope::Place;
    use crate::{Breadcrumb, Exception, Level, User, lock};

    type Lines = Arc<Mutex<Vec<String>>>;

    fn renderer(options: Options) -> (Renderer, Lines) {
        let (logger, lines) = memory(true, None);
        (Renderer::new(&options.with_env(&|_| None), logger), lines)
    }

    fn render(options: Options, event: Event) -> Option<Event> {
        let job = Job {
            id: EventId::new(),
            event: Box::new(event),
            stack: None,
            size: 0,
        };
        let (_, event, json) = renderer(options).0.render(job)?;
        assert_eq!(serde_json::from_slice::<Event>(&json).unwrap(), event);
        Some(event)
    }

    #[test]
    fn the_options_complete_the_event_and_the_event_wins() {
        let options = || {
            Options::new()
                .environment("staging")
                .release("shop@1")
                .dist("7")
                .server_name("web-1")
                .tag("region", "mx")
                .tag("a", "option")
        };
        let mut event = Event::with_message("a", Level::Error);
        event.release = Some("own".into());
        event.tags.insert("a".into(), "event".into());
        let event = render(options(), event).unwrap();
        assert_eq!(event.environment.as_deref(), Some("staging"));
        assert_eq!(event.release.as_deref(), Some("own"));
        assert_eq!(
            (event.dist.as_deref(), event.server_name.as_deref()),
            (Some("7"), Some("web-1"))
        );
        assert_eq!(
            (event.tags["region"].as_str(), event.tags["a"].as_str()),
            ("mx", "event")
        );
        assert_eq!(event.contexts["runtime"]["name"], "rustc");
        assert!(event.contexts["runtime"]["version"].as_str().unwrap().starts_with("1."));
        assert!(!event.contexts["os"]["name"].as_str().unwrap().is_empty());
    }

    #[test]
    fn the_scrubber_runs_before_before_send() {
        let seen: Lines = Arc::default();
        let texts = Arc::clone(&seen);
        let options = Options::new().before_send(move |mut event| {
            lock(&texts).push(event.message.take()?.formatted);
            event.message = Some(crate::Message::new("x".repeat(9000)));
            Some(event)
        });
        let event = render(options, Event::with_message("password=hunter2", Level::Error)).unwrap();
        assert_eq!(*lock(&seen), ["password=[Filtered]"]);
        assert_eq!(event.message.unwrap().formatted.len(), 8192);
    }

    #[test]
    fn the_scrub_options() {
        let event = || {
            let mut event = Event::with_message("password=hunter2", Level::Error);
            event.extra.insert("curp".into(), json!("X"));
            event.extra.insert("session_type".into(), json!("web"));
            event
        };
        let off = render(Options::new().scrub(false), event()).unwrap();
        assert_eq!(off.message.unwrap().formatted, "password=hunter2");
        let options = Options::new().scrub_fields(["curp"]).scrub_allow(["session_type"]);
        let on = render(options, event()).unwrap();
        assert_eq!(
            (&on.extra["curp"], &on.extra["session_type"]),
            (&json!(FILTERED), &json!("web"))
        );
    }

    #[test]
    fn before_send_can_drop_an_event_and_can_panic() {
        let event = || Event::with_message("a", Level::Error);
        assert_eq!(render(Options::new().before_send(|_| None), event()), None);
        let (mut renderer, lines) = renderer(Options::new().before_send(|_| panic!("a test panic")));
        for _ in 0..2 {
            let job = Job {
                id: EventId::new(),
                event: Box::new(event()),
                stack: None,
                size: 0,
            };
            assert!(renderer.render(job).is_none());
        }
        assert_eq!(
            *lock(&lines),
            ["[mothtrap] The function before_send panicked. The SDK dropped the event."]
        );
    }

    #[test]
    fn the_frames_go_into_the_first_exception_or_into_the_event() {
        let place = || Place {
            file: "src/a.rs".into(),
            line: 7,
            column: None,
        };
        let mut event = Event::new(Level::Error);
        event.exceptions = vec![Exception::new("A", "a"), Exception::new("B", "b")];
        let (mut renderer, _) = renderer(Options::new());
        renderer.add_frames(&mut event, Stack::of_place(place()));
        assert_eq!(event.exceptions[0].frames[0].line, Some(7));
        assert!(event.exceptions[1].frames.is_empty() && event.stacktrace.is_none());
        let mut event = Event::with_message("a", Level::Info);
        renderer.add_frames(&mut event, Stack::of_place(place()));
        assert_eq!(event.stacktrace.unwrap().frames[0].file.as_deref(), Some("src/a.rs"));
    }

    #[test]
    fn an_event_with_no_scrub_result_has_no_text() {
        let mut event = Event::with_message("secret", Level::Error);
        event.exceptions = vec![Exception::new("E", "secret")];
        event.breadcrumbs.push(Breadcrumb::new("secret"));
        event.user = Some(User::new("secret"));
        event.extra.insert("a".into(), json!("secret"));
        event.tags.insert("a".into(), "secret".into());
        event.contexts.insert("a".into(), json!({"a": "secret"}));
        event.transaction = Some("secret".into());
        hide_all(&mut event);
        let text = serde_json::to_string(&event).unwrap();
        assert!(!text.contains("secret") && text.contains(FILTERED), "{text}");
    }
}
