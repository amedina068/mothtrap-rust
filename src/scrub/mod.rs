//! The PII scrubber. It runs in the worker, before the send.
//!
//! This folder is a copy of `crates/ingest-core/src/scrub/` of the Mothtrap server at the commit
//! d54edd882d6f91524598d4358fd72250ef4e9d04. The server and the SDKs share the cases in
//! `tests/fixtures/filter-cases.json`. These parts are different here:
//!
//! - `event` walks an event of the protocol, and not the model of the server.
//! - The rules for the hash of the grouping are not here, and also not the rules of one project.
//! - `order` keeps the order of the keys of a JSON body, because this crate does not turn on `preserve_order` of
//!   `serde_json`.
//! - The SDK filters the email addresses in a text (`Emails::InText`), and it has rules for a source line.
//! - `sdk_rules` has more rules that the server does not have. Only the SDKs have them.
//! - Each text has a maximum length. The rules read the text before the cut.
//!
//! The key rules are in the module `keys`, and `route` has the names of the parts of a path. The rules for a text
//! are in `text`, `fields`, `json`, `logins`, `webhooks` and `cards`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::value::{self, KEY, MARGIN, STRING};

mod cards;
mod event;
mod fields;
mod json;
mod keys;
mod logins;
mod order;
mod route;
#[cfg(test)]
mod rules_tests;
mod sdk_rules;
#[cfg(test)]
mod tests;
mod text;
mod webhooks;
mod work;

use keys::{Facts, MAX_PARENT, Place, Secret, exact_key, normal_key};
use route::Part;

/// The text in place of a secret.
pub(crate) const FILTERED: &str = "[Filtered]";

/// What the scrubber does with an email address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Emails {
    /// It stays. This is the default of the server.
    Stay,
    /// It becomes `[Filtered]` in a text, a URL and the data of the app. It stays in the user, in a header, in the
    /// fields of a request body and in a name that the app gives. This is the rule of the SDKs.
    InText,
    /// It becomes `[Filtered]` in each place. This is the switch "Hide email addresses" of a project.
    Everywhere,
}

/// The rules of one app.
#[derive(Debug, Clone)]
pub(crate) struct Scrubber {
    /// The option `scrub_fields` in the form of `normal_key`.
    words: Vec<String>,
    /// The option `scrub_allow` in the form of `exact_key`.
    allowed: Vec<String>,
    emails: Emails,
    /// True: each text has a maximum length, and the rules that only an SDK has apply.
    is_sdk: bool,
}

impl Scrubber {
    /// `words` are more words of a secret name. `allowed` are the exact names that the key rules do not filter.
    pub(crate) fn new(words: &[String], allowed: &[String]) -> Self {
        Self {
            words: words
                .iter()
                .filter(|word| !word.is_empty())
                .map(|word| normal_key(word).into_owned())
                .collect(),
            allowed: allowed
                .iter()
                .map(|name| exact_key(name))
                .filter(|name| !name.is_empty())
                .collect(),
            emails: Emails::InText,
            is_sdk: true,
        }
    }

    /// The rules of the server: no maximum length, and the server switch for the email addresses.
    pub(crate) fn of_the_server(hide_emails: bool) -> Self {
        Self {
            emails: if hide_emails { Emails::Everywhere } else { Emails::Stay },
            is_sdk: false,
            ..Self::new(&[], &[])
        }
    }

    /// True when the name of a parameter of a message template tells about a secret.
    pub(crate) fn is_secret_param(&self, name: &str, value: &Value) -> bool {
        match self.rules(Place::Data).rule(name, "") {
            Secret::Unclear => Facts::of(name, "", false).holds_secret(value),
            Secret::No => false,
            _ => !is_plain(value),
        }
    }

    fn rules(&self, place: Place) -> Rules<'_> {
        Rules {
            scrubber: self,
            place,
            hides_emails: self.emails != Emails::Stay,
            in_answer: false,
            in_session: false,
            of_user: false,
            is_id: false,
            is_source: false,
            no_random: false,
            limit: self.is_sdk.then_some(STRING),
        }
    }

    /// Scrubs a body that the SDK sent as a string, for example
    /// `email=a&password=b` from a Node.js app with Express. A JSON object or
    /// array gets the rules of `deep` and stays a string. A form body
    /// (`form` is true for `application/x-www-form-urlencoded`) or a string
    /// of `k=v&k=v` pairs gets the rules of `query_string`. Other text gets
    /// rule 4 only. It returns `None` when the string does not change.
    ///
    /// A JSON body that does not parse, for example a body that the SDK
    /// cut, gets `json::keys` and then rules 5 and 4. A body that parses also
    /// gets these rules on its keys, and rule 4 on its numbers.
    fn body_string(&self, body: &str, form: bool) -> Option<String> {
        let input = self.rules(Place::Input);
        let trimmed = body.trim_start();
        if trimmed.starts_with(['{', '[']) && !trimmed.starts_with(FILTERED) {
            if let Ok(mut value) = serde_json::from_str::<Value>(body) {
                // The text of the full body gets the cut later.
                let input = Rules { limit: None, ..input };
                input.deep(&mut value, "");
                Self::keys_and_numbers(input, &mut value, "");
                let json = order::to_string(body, &value)?;
                // The body can have each line of a private key in its own
                // string.
                return if json.contains("PRIVATE KEY") {
                    Some(text::private_keys(&json).into_owned())
                } else {
                    Some(json)
                };
            }
            return match text::replace(json::keys(body, "", true, 0, input), |body| input.text(body, "")) {
                Cow::Owned(scrubbed) => Some(scrubbed),
                Cow::Borrowed(_) => None,
            };
        }
        if form || is_pairs(body) {
            return match self.query_string(body) {
                Cow::Owned(scrubbed) => Some(scrubbed),
                Cow::Borrowed(_) => None,
            };
        }
        match input.text(body, "") {
            Cow::Owned(scrubbed) => Some(scrubbed),
            Cow::Borrowed(_) => None,
        }
    }

    /// Applies the text rules to each key and rule 4 to each number of JSON
    /// text that is a body. So a token as a key does not stay. `parent` is the
    /// key that has the value.
    fn keys_and_numbers(input: Rules<'_>, value: &mut Value, parent: &str) {
        match value {
            Value::Object(map) => {
                for (key, value) in map.iter_mut() {
                    Self::keys_and_numbers(input, value, key);
                }
                rename_keys(map, |key| input.text(key, ""));
            }
            Value::Array(items) => {
                for item in items {
                    Self::keys_and_numbers(input, item, parent);
                }
            }
            Value::Number(number) => {
                let is_phone = keys::is_phone_id(parent);
                if matches!(cards::filter_cards(&number.to_string(), is_phone, false), Cow::Owned(_)) {
                    *value = Value::String(FILTERED.into());
                }
            }
            _ => {}
        }
    }

    /// Applies the `query_string` rules to the query of a URL. With the
    /// default rules, rule 6 applies to the part before the query: the
    /// login of the user info, the parameters of the route with a secret name
    /// and the token-like path parts become `[Filtered]`, and rule 5 and rule 4
    /// apply to each path part. The rules also apply to a fragment with a path or
    /// with parameters. A URL that does not change is not copied.
    ///
    /// `transaction` can be the template of the route.
    fn url<'a>(&self, url: &'a str, transaction: &str) -> Cow<'a, str> {
        let query = url.find('?').map_or(url.len(), |at| at + 1);
        text::replace(self.long_password(url, query), |url| self.url_parts(url, transaction))
    }

    /// The parts of a URL before and after its first `#`.
    fn url_parts<'a>(&self, url: &'a str, transaction: &str) -> Cow<'a, str> {
        let Some((rest, fragment)) = url.split_once('#') else {
            return self.path_and_query(url, transaction);
        };
        let (scrubbed, new_fragment) = (self.path_and_query(rest, transaction), self.fragment(fragment));
        if matches!((&scrubbed, &new_fragment), (Cow::Borrowed(_), Cow::Borrowed(_))) {
            return Cow::Borrowed(url);
        }
        Cow::Owned(format!("{scrubbed}#{new_fragment}"))
    }

    /// A URL with no fragment, or a fragment with a path. The two have the same
    /// rules. `url` does not call itself for a fragment, so a text with many
    /// `#` does not fill the stack.
    fn path_and_query<'a>(&self, url: &'a str, transaction: &str) -> Cow<'a, str> {
        let (path, query) = match url.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (url, None),
        };
        let new_path = self.path(path, transaction);
        let Some(query) = query else {
            return new_path;
        };
        let query = self.query_string(query);
        if matches!((&new_path, &query), (Cow::Borrowed(_), Cow::Borrowed(_))) {
            return Cow::Borrowed(url);
        }
        Cow::Owned(format!("{new_path}?{query}"))
    }

    /// The path of a URL with its scheme and its host.
    fn path<'a>(&self, url: &'a str, transaction: &str) -> Cow<'a, str> {
        let input = self.rules(Place::Input);
        let (host, path) = url.split_at(text::path_start(url));
        let is_secret = |name: &str, before: &str, value: &str| {
            input.has_app_word(name) || keys::is_secret_part(name, before, value, input.rule(name, before))
        };
        let parts = route::parts(transaction, path, is_secret);
        let is_filtered = |(part, value): (&Part, &str)| *part == Part::Secret && !fields::is_plain_text(value);
        let mut url = Cow::Borrowed(url);
        if parts.iter().zip(path.split('/')).any(is_filtered) {
            let values: Vec<&str> = parts
                .iter()
                .zip(path.split('/'))
                .map(|(part, value)| if is_filtered((part, value)) { FILTERED } else { value })
                .collect();
            url = Cow::Owned(format!("{host}{}", values.join("/")));
        }
        let is_usual = |index: usize| parts.get(index) == Some(&Part::Usual);
        text::replace(url, |url| {
            text::url_path(url, input, is_usual, &|part| input.text(part, "").into_owned())
        })
    }

    /// The fragment of a URL. It can have a route of the page (`#/reset?token=x`)
    /// or parameters (`#access_token=x`).
    fn fragment<'a>(&self, fragment: &'a str) -> Cow<'a, str> {
        if fragment.contains('?') || fragment.starts_with(['/', '!']) {
            self.path_and_query(fragment, "")
        } else if fragment.contains('=') {
            self.query_string(fragment)
        } else {
            self.rules(Place::Input).text(fragment, "")
        }
    }

    /// Applies the `request.url` rules to `data.url` of a fetch, xhr, or
    /// http breadcrumb, and the `query_string` rules to `data["http.query"]`.
    fn crumb_url(&self, data: &mut Map<String, Value>) {
        if let Some(Value::String(url)) = data.get_mut("url")
            && let Cow::Owned(scrubbed) = self.url(url, "")
        {
            *url = scrubbed;
        }
        if let Some(Value::String(query)) = data.get_mut("http.query") {
            let scrubbed = match query.strip_prefix('?') {
                Some(rest) => match self.query_string(rest) {
                    Cow::Owned(rest) => Some(format!("?{rest}")),
                    Cow::Borrowed(_) => None,
                },
                None => match self.query_string(query) {
                    Cow::Owned(scrubbed) => Some(scrubbed),
                    Cow::Borrowed(_) => None,
                },
            };
            if let Some(scrubbed) = scrubbed {
                *query = scrubbed;
            }
        }
    }

    /// Filters a password that has `&` or `#` and then an `@`: `password=a&b#c@db.test`. The pairs
    /// start at the index. The password goes to the end of the part with the last `@`.
    fn long_password<'a>(&self, text: &'a str, start: usize) -> Cow<'a, str> {
        let Some(last) = text.rfind('@') else {
            return Cow::Borrowed(text);
        };
        let input = self.rules(Place::Input);
        let mut index = start;
        for pair in text.get(start..).unwrap_or_default().split('&') {
            let end = index + pair.len();
            if let Some((name, value)) = pair.split_once('=')
                && keys::is_password(name)
                && !fields::is_plain_text(value)
                && input.is_secret_pair(&decode(name), value)
            {
                let is_long = last > end || value.contains('#');
                let value = end - value.len();
                if !is_long || last < value {
                    break;
                }
                let rest = text.get(last..).unwrap_or_default();
                let rest = rest.find(['&', '#']).and_then(|at| rest.get(at..)).unwrap_or_default();
                let before = text.get(..value).unwrap_or_default();
                return Cow::Owned(format!("{before}{FILTERED}{rest}"));
            }
            index = end + 1;
        }
        Cow::Borrowed(text)
    }

    /// Applies rule 3 to the keys and rule 4 to the values of `k=v` pairs
    /// joined by `&`. A query that does not change is not copied.
    fn query_string<'a>(&self, query: &'a str) -> Cow<'a, str> {
        text::replace(self.long_password(query, 0), |query| self.pairs(query))
    }

    /// The pairs of a query, one by one.
    fn pairs<'a>(&self, query: &'a str) -> Cow<'a, str> {
        let input = self.rules(Place::Input);
        let mut scrubbed = String::with_capacity(query.len());
        let mut changed = false;
        for (index, pair) in query.split('&').enumerate() {
            if index > 0 {
                scrubbed.push('&');
            }
            let (key, value) = match pair.split_once('=') {
                Some((key, value)) => (key, Some(value)),
                None => (pair, None),
            };
            let decoded_key = decode(key);
            let name = if self.is_sdk {
                input.query_name(key, &decoded_key)
            } else if input.hides_emails {
                text::emails(key)
            } else {
                Cow::Borrowed(key)
            };
            changed |= matches!(name, Cow::Owned(_));
            scrubbed.push_str(&name);
            let stays = fields::is_plain_text(value.unwrap_or_default()) && !input.has_app_word(&decoded_key);
            if !stays && input.is_secret_pair(&decoded_key, value.unwrap_or_default()) {
                changed |= value != Some(FILTERED);
                scrubbed.push('=');
                scrubbed.push_str(FILTERED);
            } else if let Some(value) = value {
                let text = input.text(value, "");
                scrubbed.push('=');
                if matches!(text, Cow::Owned(_)) {
                    changed = true;
                    scrubbed.push_str(&text);
                } else if self.encoded_secret(value) {
                    // For example `Bearer%20abc.def-123456`: the decoded
                    // value has a token.
                    changed = true;
                    scrubbed.push_str(FILTERED);
                } else {
                    scrubbed.push_str(value);
                }
            }
        }
        if changed {
            Cow::Owned(scrubbed)
        } else {
            Cow::Borrowed(query)
        }
    }

    /// True when a percent-encoded query value has a secret after the
    /// decode, for example the login of a URL. The rules of `text` find it.
    fn encoded_secret(&self, value: &str) -> bool {
        if !value.contains(['%', '+']) {
            return false;
        }
        let decoded = decode(value);
        decoded != value && matches!(self.rules(Place::Input).text(&decoded, ""), Cow::Owned(_))
    }
}

/// The key that is next to `code` in the answer of an OAuth server.
const STATE: &str = "state";

/// The rules of the app for one place of an event.
#[derive(Clone, Copy)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool tells its own fact about the value"
)]
struct Rules<'a> {
    scrubber: &'a Scrubber,
    place: Place,
    /// An email address becomes `[Filtered]`.
    hides_emails: bool,
    /// The value is in an answer or in an error, for example in `response`. There, `code` is the
    /// cause.
    in_answer: bool,
    /// The value is in an object such as `session`, at each depth.
    in_session: bool,
    /// The value is in the user. The app gives it on purpose.
    of_user: bool,
    /// The text is an id. Many ids have 13 to 19 digits, as a card number has.
    is_id: bool,
    /// The text is a line of source code. There, the value of a key is most times code.
    is_source: bool,
    /// The value is under `key` or `code`, and it has no random text at any depth.
    no_random: bool,
    /// The maximum number of characters of each text. `None`: no maximum.
    limit: Option<usize>,
}

impl Rules<'_> {
    /// The same rules for the parameters of a query or a form.
    fn of_input(self) -> Self {
        Self {
            place: Place::Input,
            ..self
        }
    }

    /// The rules for the user: a phone number with `+` is not a card number.
    fn of_user(self) -> Self {
        Self { of_user: true, ..self }.with_emails()
    }

    /// The rules for an id: no rule for card numbers.
    fn of_id(self) -> Self {
        Self { is_id: true, ..self }
    }

    /// The rules for a line of source code. In a query in a line, `code` is a code of one use.
    fn of_source(self) -> Self {
        Self {
            is_source: true,
            ..self.of_input()
        }
    }

    /// The rules for a place where an email address stays, except with the switch of the server.
    fn with_emails(self) -> Self {
        Self {
            hides_emails: self.scrubber.emails == Emails::Everywhere,
            ..self
        }
    }

    /// The rules for the value of the object with this name.
    fn under(self, name: &str) -> Self {
        Self {
            in_answer: keys::answers(name).unwrap_or(self.in_answer),
            in_session: self.in_session || keys::is_holder(name),
            ..self
        }
    }

    /// Filters the email addresses in the names of the keys. No value goes away. As in the Python SDK, only the switch
    /// of the server does it.
    fn hide_names(self, map: &mut Map<String, Value>) {
        if self.scrubber.emails == Emails::Everywhere {
            rename_keys(map, text::emails);
        }
    }

    /// Applies rule 3 to the keys and rule 4 to the strings, at all depths.
    ///
    /// The walk is recursive. The normalization cuts each free-form value at
    /// `MAX_DEPTH` levels, and a body string that the scrubber parses comes
    /// from `serde_json`, which refuses more than 128 levels. So the depth
    /// has a limit, and the stack cannot overflow.
    ///
    /// `parent` is the key that has the value. An array gives its own key to
    /// its items.
    fn deep(self, value: &mut Value, parent: &str) {
        match value {
            Value::Object(map) => {
                let is_oauth =
                    self.place == Place::Data && fields::OAUTH_NAMES.iter().any(|name| map.contains_key(*name));
                let has_state = map.contains_key(STATE);
                for (key, value) in map.iter_mut() {
                    if self.limit.is_some() && is_open(key, KEY) {
                        // The end of the name is not known, and it can tell about a secret.
                        if !is_plain(value) {
                            *value = FILTERED.into();
                        }
                    } else if is_oauth && keys::is_code(key) {
                        self.of_input().entry(key, value, parent, has_state);
                    } else {
                        self.entry(key, value, parent, has_state);
                    }
                }
                self.hide_names(map);
                if self.limit.is_some() {
                    rename_keys(map, |key| self.limited(key, KEY, Cow::Borrowed));
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.deep(item, parent);
                }
            }
            Value::String(text) => {
                if let Cow::Owned(scrubbed) =
                    self.limited(text, self.limit.unwrap_or(STRING), |text| self.text(text, parent))
                {
                    *text = scrubbed;
                }
            }
            _ => {}
        }
    }

    /// Applies a rule to a text, and then cuts the text. The rule reads the characters after the limit, because a
    /// part of a secret does not look like a secret.
    fn limited<'t>(self, text: &'t str, limit: usize, rule: impl FnOnce(&'t str) -> Cow<'t, str>) -> Cow<'t, str> {
        let clean = rule(text);
        if self.limit.is_none() || (text.len() <= limit && clean.len() <= limit) {
            return clean;
        }
        if is_open(text, limit) {
            return Cow::Owned(cut_open(&clean, limit));
        }
        if clean.chars().nth(limit).is_none() {
            return clean;
        }
        Cow::Owned(value::cut(clean.into_owned(), limit))
    }

    /// Applies the rules to a key with its value. `has_state` is true when the object has `STATE`.
    fn entry(self, key: &str, value: &mut Value, parent: &str, has_state: bool) {
        let rule = match self.rule(key, parent) {
            Secret::Unclear if Facts::of(key, parent, has_state).holds_secret(value) => Secret::Yes,
            Secret::Unclear => Secret::No,
            rule => rule,
        };
        let mut rules = self;
        if rule == Secret::No && !self.no_random && self.is_random_name(key, parent) {
            if sdk_rules::is_random_value(value) {
                *value = Value::String(FILTERED.into());
                return;
            }
            rules.no_random = true;
        }
        let is_walked = rule == Secret::No || (rule == Secret::NotObject && value.is_object());
        if is_walked {
            // A list in PHP can be an object with the keys `0`, `1` and more.
            let is_list = key.bytes().all(|byte| byte.is_ascii_digit());
            // Each item gets the name of its parent, so a long name is an empty text.
            let parent = match key {
                _ if is_list => parent,
                key if key.len() > MAX_PARENT => "",
                key => key,
            };
            let has_fields = match &*value {
                Value::Object(_) | Value::Array(_) => true,
                // JSON text.
                Value::String(text) => text.contains('{'),
                _ => false,
            };
            if has_fields {
                rules.under(parent).deep(value, parent);
            } else {
                rules.deep(value, parent);
            }
        } else if !is_plain(value) || self.has_app_word(key) {
            *value = Value::String(FILTERED.into());
        }
    }

    /// The rules for the tags. With the switch of the server, an email address in a tag
    /// stays, because the search and the filters of the issues read it.
    fn of_tags(self) -> Self {
        Self {
            hides_emails: self.scrubber.emails == Emails::InText,
            ..self
        }
    }

    /// Rule 3 for a key. `parent` is the key of the object that has this key,
    /// or an empty text.
    ///
    /// A word of the app wins over the allow list, and the allow list
    /// wins over the default rules.
    fn rule(self, key: &str, parent: &str) -> Secret {
        if self.has_app_word(key) {
            return Secret::Yes;
        }
        let mut rule = keys::rule(key, parent, self.place);
        if self.in_session && keys::is_session_secret(key) {
            rule = Secret::Yes;
        }
        if rule == Secret::Unclear && self.in_answer && keys::is_code(key) {
            return Secret::No;
        }
        if rule != Secret::No && self.scrubber.allowed.contains(&exact_key(key)) {
            return Secret::No;
        }
        rule
    }

    /// Rule 3 for a key in a text. The rules do not look at the fields of an
    /// object that is not JSON.
    fn text_rule(self, key: &str) -> Secret {
        match self.rule(key, "") {
            Secret::NotObject => Secret::Yes,
            rule => rule,
        }
    }

    #[cfg(test)]
    fn is_secret(self, key: &str) -> bool {
        self.rule(key, "") != Secret::No
    }

    /// `is_secret` for a key with its value.
    fn is_secret_pair(self, key: &str, value: &str) -> bool {
        match self.rule(key, "") {
            Secret::Unclear => Facts::of(key, "", false).is_secret_text(value),
            rule => rule != Secret::No,
        }
    }

    /// True when the key has a word of the app. Such a key has no value
    /// that stays.
    fn has_app_word(self, key: &str) -> bool {
        keys::has_word(key, &self.scrubber.words)
    }

    /// True when the key ends with a word such as `password`, or with a word
    /// of the app.
    fn is_strong(self, key: &str) -> bool {
        keys::is_strong(key, &self.scrubber.words)
    }

    /// True when the key is sensitive and contains a word such as `password`.
    fn has_strong(self, key: &str) -> bool {
        keys::has_strong(key, &self.scrubber.words) && matches!(self.text_rule(key), Secret::Yes | Secret::Unclear)
    }

    /// Applies rule 5 and rule 4 to one string. `parent` is the key that has the
    /// string.
    fn text<'t>(self, text: &'t str, parent: &str) -> Cow<'t, str> {
        let is_query = self.place == Place::Data
            && text.contains('=')
            && keys::is_request(parent)
            && is_pairs(text)
            && (keys::is_input(parent) || self.has_secret_code(text, parent));
        let rules = if is_query { self.of_input() } else { self };
        text::values(text, parent, rules)
    }

    /// True when a `code` in the pairs of a query is a code of one use.
    fn has_secret_code(self, text: &str, parent: &str) -> bool {
        !self.in_answer
            && text
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .any(|(key, value)| keys::is_code(key) && Facts::of(key, parent, false).is_secret_text(value))
    }
}

/// True for a message or a rule of a validation, and for a list of them.
fn is_message(value: &Value) -> bool {
    match value {
        Value::String(text) => keys::is_message(text) || keys::is_short_message(text),
        Value::Array(items) => !items.is_empty() && items.iter().all(is_message),
        _ => false,
    }
}

/// Gives a new name to each key that `rename` changes. If two keys get the same
/// name, the second one becomes `[Filtered] 2`, so no value goes away.
fn rename_keys(map: &mut Map<String, Value>, rename: impl Fn(&str) -> Cow<'_, str>) {
    let is_new = |key: &str| matches!(rename(key), Cow::Owned(_));
    if !map.keys().any(|key| is_new(key)) {
        return;
    }
    let mut used: HashSet<String> = map.keys().filter(|key| !is_new(key)).cloned().collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    *map = std::mem::take(map)
        .into_iter()
        .map(|(key, value)| {
            let Cow::Owned(name) = rename(&key) else {
                return (key, value);
            };
            let count = counts.entry(name.clone()).or_insert(1);
            let mut unique = name.clone();
            while !used.insert(unique.clone()) {
                *count += 1;
                unique = format!("{name} {count}");
            }
            (unique, value)
        })
        .collect();
}

/// True for a value that is never a secret: `null`, `true`, `false` and an
/// empty value.
fn is_plain(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) => true,
        Value::Number(_) => false,
        Value::String(text) => fields::is_plain_text(text),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
    }
}

/// True when the text is `k=v` pairs joined by `&`: each part has `=`, and
/// each key is not empty and has no white space.
fn is_pairs(text: &str) -> bool {
    !text.is_empty()
        && text.split('&').all(|pair| {
            pair.split_once('=')
                .is_some_and(|(key, _)| !key.is_empty() && !key.contains(char::is_whitespace))
        })
}

/// True for a text whose end is not known, because the SDK cut it after the limit and the margin.
fn is_open(text: &str, limit: usize) -> bool {
    text.len() >= limit + MARGIN && text.chars().nth(limit + MARGIN - 1).is_some()
}

/// Cuts a text whose end is not known.
///
/// The rules do not know a part of a secret at the end, for example of a card number. So the last characters do not
/// go out. The text up to the last `[Filtered]` has no open secret.
fn cut_open(clean: &str, limit: usize) -> String {
    let is_base64 = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    let last = clean.trim_end_matches(is_base64).len();
    // A JSON Web Token with no end.
    let is_token = clean.get(last..).is_some_and(|word| word.starts_with("eyJ"));
    let clean = if is_token {
        format!("{}{FILTERED}", clean.get(..last).unwrap_or_default())
    } else {
        clean.to_owned()
    };
    let known = clean.rfind(FILTERED).map_or(0, |at| at + FILTERED.len());
    let known = clean.get(..known).unwrap_or_default().chars().count();
    let length = clean.chars().count().saturating_sub(MARGIN).max(known);
    let mut text: String = clean.chars().take(length.min(limit.saturating_sub(3))).collect();
    text.push_str("...");
    text
}

/// Decodes a percent-encoded name or value of a form. A `+` is a space.
fn decode(text: &str) -> Cow<'_, str> {
    if !text.contains(['%', '+']) {
        return Cow::Borrowed(text);
    }
    let bytes = text.as_bytes();
    let hex = |at: usize| bytes.get(at).and_then(|&byte| char::from(byte).to_digit(16));
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        at += 1;
        decoded.push(match (byte, hex(at), hex(at + 1)) {
            (b'%', Some(high), Some(low)) => {
                at += 2;
                (high * 16 + low) as u8
            }
            (b'+', ..) => b' ',
            _ => byte,
        });
    }
    Cow::Owned(String::from_utf8_lossy(&decoded).into_owned())
}

/// True for the note of `value::serialize` about a list or an object that is too long: `[12 more items]` or
/// `[more keys]`.
fn is_note_text(text: &str) -> bool {
    let count = text.strip_prefix('[').and_then(|note| {
        note.strip_suffix("more items]")
            .or_else(|| note.strip_suffix("more keys]"))
    });
    count.is_some_and(|count| {
        count.is_empty()
            || count
                .strip_suffix(' ')
                .is_some_and(|count| count.parse::<usize>().is_ok())
    })
}
