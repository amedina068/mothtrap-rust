//! Applies the rules to each part of an event of the protocol.
//!
//! This is `Scrubber::scrub_value` of the server for the shape of the protocol. The parts for `is_sdk` have the
//! rules that only an SDK has: the user, the transaction, the source lines and the numbers of a body.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::keys::{Facts, Place, Secret};
use super::sdk_rules::is_random_value;
use super::{Emails, FILTERED, Rules, STATE, Scrubber, is_note_text, is_plain, rename_keys, text};
use crate::event::{Breadcrumb, Event, Exception, Frame, Request, User, limits};
use crate::value::{self, MORE, STRING};

/// The headers with a login. Their value never goes out.
const SENSITIVE_HEADERS: [&str; 4] = ["authorization", "proxy-authorization", "cookie", "set-cookie"];

/// The headers that hold a URL. They get the rules of `request.url`, for
/// example a reset token in the path of `Referer`.
const URL_HEADERS: [&str; 2] = ["referer", "origin"];

impl Scrubber {
    /// Filters the secrets of an event.
    pub(crate) fn scrub(&self, event: &mut Event) {
        let data = self.rules(Place::Data);
        if let Some(message) = &mut event.message {
            data.clean(&mut message.formatted, limits::MESSAGE);
            if let Some(template) = &mut message.template {
                data.clean(template, limits::MESSAGE);
            }
            for value in &mut message.params {
                data.deep(value, "");
            }
        }
        for exception in &mut event.exceptions {
            self.exception(exception);
        }
        if let Some(stacktrace) = &mut event.stacktrace {
            self.frames(&mut stacktrace.frames);
        }
        for crumb in &mut event.breadcrumbs {
            self.breadcrumb(crumb);
        }
        if let Some(user) = &mut event.user {
            self.user(user);
        }
        for (key, value) in &mut event.tags {
            data.of_tags().pair(key, value, limits::TAG_VALUE);
        }
        // The request reads the route in the transaction before a rule changes it.
        let transaction = event.transaction.as_deref().unwrap_or_default();
        if let Some(request) = &mut event.request {
            self.request(request, transaction);
        }
        if let Some(transaction) = event.transaction.as_mut().filter(|_| self.is_sdk) {
            let limit = limits::TRANSACTION;
            data.change(transaction, limit, |text| {
                text::replace(data.text(text, ""), |text| self.path(text, ""))
            });
        }
        data.fields(&mut event.extra);
        self.contexts(&mut event.contexts);
        if self.emails == Emails::Everywhere {
            hide_emails_in_names(event);
        }
    }

    fn exception(&self, exception: &mut Exception) {
        let data = self.rules(Place::Data);
        if let Some(message) = &mut exception.message {
            data.clean(message, limits::MESSAGE);
        }
        if let Some(mechanism) = &mut exception.mechanism {
            data.fields(&mut mechanism.data);
        }
        self.frames(&mut exception.frames);
    }

    fn frames(&self, frames: &mut [Frame]) {
        let data = self.rules(Place::Data);
        for frame in frames {
            data.fields(&mut frame.vars);
            if let Some(context) = frame.context.as_mut().filter(|_| self.is_sdk) {
                let source = data.of_source();
                let lines = context.pre.iter_mut().chain(&mut context.post);
                for line in lines.chain([&mut context.line]) {
                    source.clean(line, limits::LINE);
                }
            }
        }
    }

    fn breadcrumb(&self, crumb: &mut Breadcrumb) {
        let data = self.rules(Place::Data);
        if let Some(message) = &mut crumb.message {
            data.clean(message, limits::MESSAGE);
        }
        if self.is_sdk {
            // The rules for a text cut the URL, so the rules for a URL also read it before.
            self.crumb_url(&mut crumb.data);
        }
        data.fields(&mut crumb.data);
        self.crumb_url(&mut crumb.data);
        // A long URL can grow again, because the last rules can filter its `...`.
        if self.is_sdk
            && let Some(Value::String(url)) = crumb.data.get_mut("url")
        {
            *url = value::cut(std::mem::take(url), STRING);
        }
    }

    /// The app gives the user on purpose, so an email address stays.
    fn user(&self, user: &mut User) {
        let data = self.rules(Place::Data).of_user();
        data.fields(&mut user.data);
        if !self.is_sdk {
            return;
        }
        let texts = [
            (&mut user.id, limits::USER_ID, data.of_id()),
            (&mut user.username, limits::USERNAME, data.of_id()),
            (&mut user.email, limits::USER_EMAIL, data),
            (&mut user.name, limits::USER_NAME, data),
            (&mut user.ip_address, limits::IP_ADDRESS, data),
        ];
        for (text, limit, rules) in texts {
            if let Some(text) = text {
                rules.clean(text, limit);
            }
        }
        if self.has_word("ip_address") {
            user.ip_address = None;
        }
    }

    fn contexts(&self, contexts: &mut Map<String, Value>) {
        let data = self.rules(Place::Data);
        for (name, context) in contexts.iter_mut() {
            let is_secret = self.is_sdk
                && match data.rule(name, "") {
                    Secret::No | Secret::NotObject => false,
                    Secret::Unclear => Facts::of(name, "", false).holds_secret(context),
                    _ => true,
                };
            let is_secret = is_secret || (data.is_random_name(name, "") && is_random_value(context));
            let Value::Object(context) = context else {
                continue;
            };
            if is_secret {
                for value in context.values_mut().filter(|value| !is_plain(value)) {
                    *value = FILTERED.into();
                }
                continue;
            }
            let data = data.under(name);
            let has_state = context.contains_key(STATE);
            for (key, value) in context.iter_mut() {
                let is_id = name == "trace" && matches!(key.as_str(), "trace_id" | "span_id" | "parent_span_id");
                if !is_id {
                    data.entry(key, value, name, has_state);
                }
            }
            data.hide_names(context);
        }
        data.hide_names(contexts);
    }

    /// `transaction` can be the template of the route.
    fn request(&self, request: &mut Request, transaction: &str) {
        let input = self.rules(Place::Input);
        let is_form = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .is_some_and(|(_, value)| {
                value
                    .trim()
                    .to_ascii_lowercase()
                    .starts_with("application/x-www-form-urlencoded")
            });
        self.headers(&mut request.headers);
        for (name, value) in &mut request.cookies {
            let is_note = name == MORE && is_note_text(value);
            if !is_note && !value.is_empty() {
                FILTERED.clone_into(value);
            }
        }
        hide_names(input, &mut request.cookies);
        // A person writes the fields of a body. An address there tells who has the error.
        let fields = input.with_emails();
        match &mut request.body {
            Some(Value::String(body)) => {
                if let Some(scrubbed) = self.body_string(body, is_form) {
                    *body = scrubbed;
                }
                if let Cow::Owned(scrubbed) = self.url_body(body) {
                    *body = scrubbed;
                }
                input.change(body, STRING, |body| Cow::Borrowed(body));
            }
            Some(body) => {
                fields.deep(body, "");
                if self.is_sdk {
                    Self::keys_and_numbers(fields, body, "");
                }
            }
            None => {}
        }
        for (name, value) in &mut request.env {
            input.pair(name, value, STRING);
        }
        match &mut request.query {
            Some(Value::String(query)) => input.change(query, limits::QUERY, |query| self.query_string(query)),
            Some(query) => {
                input.deep(query, "");
                Self::keys_and_numbers(input, query, "");
                if self.is_sdk {
                    input.encoded_fields(query);
                }
            }
            None => {}
        }
        if let Some(url) = &mut request.url {
            input.change(url, limits::URL, |url| self.url(url, transaction));
        }
    }

    fn headers(&self, headers: &mut BTreeMap<String, String>) {
        let input = self.rules(Place::Input);
        for (name, value) in headers.iter_mut() {
            let lower = name.to_ascii_lowercase();
            if SENSITIVE_HEADERS.contains(&lower.as_str()) {
                if !value.is_empty() {
                    FILTERED.clone_into(value);
                }
            } else if URL_HEADERS.contains(&lower.as_str()) {
                input.change(value, usize::MAX, |url| self.url(url, ""));
                input.pair(name, value, limits::HEADER);
                input.change(value, limits::HEADER, |url| self.url(url, ""));
            } else {
                input.with_emails().pair(name, value, limits::HEADER);
            }
        }
        hide_names(input, headers);
    }

    /// True when the option `scrub_fields` has a word of this name.
    fn has_word(&self, name: &str) -> bool {
        self.rules(Place::Data).has_app_word(name)
    }
}

impl Rules<'_> {
    /// Applies the rules to an object of the app.
    fn fields(self, fields: &mut Map<String, Value>) {
        let mut value = Value::Object(std::mem::take(fields));
        self.deep(&mut value, "");
        if let Value::Object(clean) = value {
            *fields = clean;
        }
    }

    /// Applies the rules to a text, and then cuts it.
    fn clean(self, text: &mut String, limit: usize) {
        self.change(text, limit, |text| self.text(text, ""));
    }

    /// Applies one rule to a text, and then cuts it.
    fn change(self, text: &mut String, limit: usize, rule: impl for<'t> Fn(&'t str) -> Cow<'t, str>) {
        if let Cow::Owned(clean) = self.limited(text, limit, rule) {
            *text = clean;
        }
    }

    /// Applies the rules to a text with its key.
    fn pair(self, key: &str, text: &mut String, limit: usize) {
        let mut value = Value::String(std::mem::take(text));
        let limit = self.limit.map(|_| limit);
        Self { limit, ..self }.entry(key, &mut value, "", false);
        if let Value::String(clean) = value {
            *text = clean;
        }
    }
}

/// Filters the email addresses in the names of the headers or the cookies.
fn hide_names(rules: Rules<'_>, values: &mut BTreeMap<String, String>) {
    if rules.scrubber.emails != Emails::Everywhere
        || !values.keys().any(|name| matches!(text::emails(name), Cow::Owned(_)))
    {
        return;
    }
    let fields = std::mem::take(values).into_iter();
    let mut fields = fields.map(|(name, value)| (name, value.into())).collect();
    rename_keys(&mut fields, text::emails);
    *values = fields
        .into_iter()
        .filter_map(|(name, value)| Some((name, value.as_str()?.to_owned())))
        .collect();
}

/// Filters the email addresses in the names that the app gives to an event, to an error and to a
/// breadcrumb. `[Filtered]` can be longer than an address, so each name keeps its maximum length.
fn hide_emails_in_names(event: &mut Event) {
    let hide = |text: &mut Option<String>, limit: usize| {
        if let Some(text) = text
            && let Cow::Owned(hidden) = text::emails(text)
        {
            *text = value::cut(hidden, limit);
        }
    };
    hide(&mut event.transaction, limits::TRANSACTION);
    hide(&mut event.logger, limits::LOGGER);
    hide(&mut event.server_name, limits::SERVER_NAME);
    for exception in &mut event.exceptions {
        hide(&mut exception.kind, limits::TYPE);
    }
    for crumb in &mut event.breadcrumbs {
        hide(&mut crumb.category, limits::CATEGORY);
    }
}
