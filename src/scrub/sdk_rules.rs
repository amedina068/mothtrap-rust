//! The rules that only the SDKs have. The server does not have them.
//!
//! The Go SDK has the same rules in `internal/scrub/`. `tests/fixtures/sdk-cases.json` has the cases of
//! the two. Each rule comes after the rules of the server for the same text, so it can only filter more. The rules
//! are:
//!
//! - A login with no scheme, before a host that is not a domain: `admin:hunter2@proxy:8080` and `//ana:x@proxy`.
//! - A token in the place of the user: `https://TOKEN:x-oauth-basic@github.com` and `TOKEN@github.com/acme`.
//! - A body that is one URL, and a percent-encoded secret in a query that is an object.
//! - A secret in the name of a parameter of a query or a form: `ghp_x=1` and `postgres://ana:a?b@host/a?c=1`.
//! - A random text under the name `key` or `code` in the data of the app.
//! - In a source line, a text after the name of a secret: `Set("X-Api-Key", "abc123")`.

use std::borrow::Cow;

use serde_json::Value;

use super::fields::{Quote, block_end, is_name, is_plain_text, is_quote, is_scheme, string_end};
use super::keys::{self, Facts, MAX_PARENT, Place, Secret, exact_key};
use super::logins::{self, ENCODED_URL_START, Login, MAX_PORT_DIGITS, URL_START, starts_url};
use super::text::{EMAIL_HOST, Edits, has_encoded_mark, has_word, replace, token_like, uuid};
use super::work::{Source, Work};
use super::{FILTERED, Rules, Scrubber, decode};

/// The length of the shortest random text.
const SHORTEST_RANDOM: usize = 16;

/// The number of bytes after an `@` that can tell about a host.
const MAX_LOGIN_HOST: usize = 300;

/// The password of a login that has a token in the place of the user.
const TOKEN_MARK: &str = "x-oauth-basic";

/// The maximum number of `#` around a raw text of Rust.
const MAX_HASHES: usize = 16;

/// How many times a value of a query can be percent-encoded.
const ENCODED_LEVELS: usize = 3;

/// The usual words before an address. Then only a port after the host shows that the text between them is a
/// password. A number is also such a word: `10:30@office`.
const NO_USER_NAMES: [&str; 13] = [
    "mailto", "email", "mail", "correo", "to", "from", "cc", "bcc", "npm", "sip", "sips", "xmpp", "acct",
];

/// The words of the usual names of a secret. In `["password", "api_key"]`, the second text is such a name and not a
/// password.
const SECRET_NAME_WORDS: [&str; 68] = [
    "access",
    "account",
    "api",
    "apikey",
    "app",
    "auth",
    "authentication",
    "authorization",
    "bearer",
    "card",
    "client",
    "code",
    "confirm",
    "confirmation",
    "cookie",
    "cookies",
    "credential",
    "credentials",
    "credit",
    "csrf",
    "current",
    "cvc",
    "cvv",
    "db",
    "encryption",
    "hash",
    "header",
    "id",
    "jwt",
    "key",
    "keys",
    "license",
    "new",
    "number",
    "oauth",
    "old",
    "otp",
    "passcode",
    "passphrase",
    "passwd",
    "password",
    "passwords",
    "pin",
    "private",
    "proxy",
    "pwd",
    "recovery",
    "refresh",
    "remember",
    "reset",
    "secret",
    "secrets",
    "security",
    "session",
    "set",
    "sid",
    "sig",
    "signature",
    "signing",
    "ssn",
    "token",
    "tokens",
    "type",
    "user",
    "verification",
    "webhook",
    "x",
    "xsrf",
];

/// Applies the rules of this file to a text. `full` is the text before the rules of the server.
pub(super) fn values<'a>(mut text: Cow<'a, str>, full: &str, rules: Rules<'_>) -> Cow<'a, str> {
    let is_marked = || full.contains(TOKEN_MARK);
    if full.contains('@') {
        if full.contains(':') {
            text = replace(text, |text| token_users(text, false, is_marked()));
            text = replace(text, bare_logins);
        }
        text = replace(text, tokens_before_hosts);
    }
    if has_encoded_mark(&text) {
        text = replace(text, |text| token_users(text, true, is_marked()));
    }
    if rules.is_source {
        return replace(text, |text| arguments(text, rules));
    }
    let has_name = || has_word(full, b"key") || has_word(full, b"code");
    if rules.place == Place::Data && full.contains([':', '=']) && has_name() {
        text = replace(text, |text| random_keys(text, rules));
    }
    text
}

/// True for one random word, for example `Zq7Rk2Lm9Xp4Vt8B` or a hash with 32 or more characters. The word can have
/// the marks of a credential: `4/0AX4XfWhzq9XkT2mVbR7`. A UUID, the name of a type and the name of a file are not
/// random.
fn is_random(text: &str) -> bool {
    if text.len() < SHORTEST_RANDOM || !text.bytes().all(is_credential) {
        return false;
    }
    if token_like(text) || is_random_word(text) {
        return true;
    }
    if uuid(text) || is_file_name(text) {
        return false;
    }
    let text = if text.ends_with('=') {
        // Only Base64 ends with `=`. There, `+` and `/` are characters of the word.
        Cow::Owned(text.replace(['+', '/'], ""))
    } else {
        Cow::Borrowed(text)
    };
    text.split(|c: char| !c.is_ascii_alphanumeric()).any(is_random_word)
}

/// True for a word that has a small letter, a capital and a digit in no order.
fn is_random_word(text: &str) -> bool {
    let has = |matches: fn(&u8) -> bool| text.as_bytes().iter().any(matches);
    text.len() >= SHORTEST_RANDOM
        && text.bytes().all(is_word_or_join)
        && has(u8::is_ascii_lowercase)
        && has(u8::is_ascii_uppercase)
        && has(u8::is_ascii_digit)
        && keys::is_long_token(text)
}

/// True for a text that ends with the extension of a file: `uploads/aB3dE5fG7hJ9kL2mN4.jpg`.
fn is_file_name(text: &str) -> bool {
    text.rsplit_once('.').is_some_and(|(_, end)| {
        (1..=5).contains(&end.len())
            && end
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
            && end.bytes().any(|byte| byte.is_ascii_lowercase())
    })
}

/// True for a value that has a random text at any depth.
pub(super) fn is_random_value(value: &Value) -> bool {
    match value {
        Value::String(text) => is_random(text),
        Value::Array(items) => items.iter().any(is_random_value),
        Value::Object(map) => map.values().any(is_random_value),
        _ => false,
    }
}

/// A character of a credential.
fn is_credential(byte: u8) -> bool {
    is_word_or_join(byte) || b".~+/=|:".contains(&byte)
}

/// A letter, a digit, `_` or `-`.
fn is_word_or_join(byte: u8) -> bool {
    is_word(byte) || byte == b'-'
}

/// A letter, a digit or `_`.
fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The number of bytes at the start of the text that match.
fn run(text: &str, matches: impl Fn(u8) -> bool) -> usize {
    text.bytes().take_while(|&byte| matches(byte)).count()
}

fn byte_at(text: &str, index: usize) -> Option<u8> {
    text.as_bytes().get(index).copied()
}

fn from(text: &str, start: usize) -> &str {
    text.get(start..).unwrap_or_default()
}

fn part(text: &str, start: usize, end: usize) -> &str {
    text.get(start..end).unwrap_or_default()
}

/// Filters a random text after `key` or `code` in a text: `key=x`, `"key":"x"` and `"key":{"a":"x"}`. The quotes can
/// have backslashes. In `key: x`, the name is most times prose.
fn random_keys<'a>(text: &'a str, rules: Rules<'_>) -> Cow<'a, str> {
    let work = Work::of(text);
    let source = Source::new(text, &work);
    let mut edits = Edits::new(text);
    let mut index = 0;
    // No text before this index is in an object with a random text.
    let mut clean = 0;
    while let Some(at) = source.find(index, source.len(), |byte| matches!(byte, b':' | b'=')) {
        if source.is_over() {
            break;
        }
        let (name, around) = name_before(text, source, index, at);
        index = at + 1;
        let mut start = index;
        if around.is_some() {
            start += source.run(index, |byte| byte.is_ascii_whitespace());
        }
        if name.is_empty() || (source.get(at) == Some(&b':') && around.is_none()) {
            continue;
        }
        // If a rule of the server filtered the name with the value before it, the name is not known.
        if name != FILTERED && !rules.is_random_name(name, "") {
            continue;
        }
        let mut new = Cow::Borrowed(FILTERED);
        let (end, is_secret) = if let Some(open) = Quote::at(source, start) {
            start += open.len();
            let end = string_end(source, start, open);
            (end, is_random(&without_slashes(part(text, start, end))))
        } else if let Some(around) = around
            && matches!(source.get(start), Some(b'{' | b'['))
        {
            if start < clean || from(text, start).starts_with(FILTERED) {
                continue;
            }
            clean = block_end(source, start);
            let quote = format!("{}{}", "\\".repeat(around.slashes), char::from(around.byte));
            new = Cow::Owned(format!("{quote}{FILTERED}{quote}"));
            (clean, has_random(text, source, start, clean))
        } else {
            // The value ends at the next `=`, so no part of the text is in two values. Base64 text ends with `=`.
            let end = start + source.run(start, |byte| byte != b'=' && is_credential(byte));
            let end = end + source.run(end, |byte| byte == b'=');
            let value = part(text, start, end).trim_end_matches(['.', ':']);
            (start + value.len(), is_random(value))
        };
        if source.is_over() {
            break;
        }
        if is_secret {
            edits.replace(start, end, &new);
            index = index.max(end);
        }
    }
    if source.is_over() {
        // The rule did not read the text after this index.
        edits.replace(index, text.len(), FILTERED);
    }
    edits.finish()
}

/// The name before a sign, and its quote. It does not read the text before `start`.
fn name_before<'a>(text: &'a str, source: Source<'_>, start: usize, sign: usize) -> (&'a str, Option<Quote>) {
    let end = sign - source.back(start, sign, |byte| byte.is_ascii_whitespace());
    let last = end.checked_sub(1).filter(|&last| last >= start);
    if let Some(quote_at) = last
        && let Some(&byte) = source.get(quote_at).filter(|&&byte| is_quote(byte))
    {
        let last = quote_at - source.back(start, quote_at, |byte| byte == b'\\');
        let first = last - source.back(start, last, is_name);
        if first <= start || source.get(first - 1) != Some(&byte) {
            return ("", None);
        }
        let slashes = quote_at - last;
        return (part(text, first, last), Some(Quote { byte, slashes }));
    }
    if end != sign {
        // In `key = x`, the text is most times prose or code.
        return ("", None);
    }
    (part(text, end - source.back(start, end, is_name), end), None)
}

/// True when an object or a list in a text has a random text.
fn has_random(text: &str, source: Source<'_>, start: usize, end: usize) -> bool {
    let mut index = start;
    while index < end && !source.is_over() {
        if let Some(open) = Quote::at(source, index) {
            let first = index + open.len();
            let last = string_end(source, first, open).min(end);
            if is_random(&without_slashes(part(text, first, last))) {
                return true;
            }
            index = last + open.len();
            continue;
        }
        let length = source.run(index, is_credential);
        if is_random(part(text, index, end.min(index + length))) {
            return true;
        }
        index += length.max(1);
    }
    false
}

/// Removes the backslashes before each `/`. JSON text can have them.
fn without_slashes(text: &str) -> Cow<'_, str> {
    if !text.contains("\\/") {
        return Cow::Borrowed(text);
    }
    let Some((before, last)) = text.rsplit_once('/') else {
        return Cow::Borrowed(text);
    };
    let mut clean = String::with_capacity(text.len());
    for part in before.split('/') {
        clean.push_str(part.trim_end_matches('\\'));
        clean.push('/');
    }
    clean.push_str(last);
    Cow::Owned(clean)
}

/// Filters the user of a URL when it is a token. The rules of the server already filtered the password, or the
/// password is empty. `is_marked` tells that a login of the text had the password `TOKEN_MARK`.
fn token_users(text: &str, encoded: bool, is_marked: bool) -> Cow<'_, str> {
    let url_start = if encoded { &ENCODED_URL_START } else { &URL_START };
    let mut edits = Edits::new(text);
    let mut index = 0;
    while let Some(found) = url_start.find_at(text, index) {
        let start = found.end();
        let login = Login::read(text.as_bytes(), start, encoded);
        index = login.end.max(start);
        let (Some(at), Some((colon, password))) = (login.at, login.colon) else {
            continue;
        };
        if colon >= at || colon == start {
            continue;
        }
        let password = part(text, password, at);
        let is_token = || is_random(part(text, start, colon));
        if (password == FILTERED && is_marked) || (matches!(password, FILTERED | "") && is_token()) {
            edits.replace(start, at, FILTERED);
        }
    }
    edits.finish()
}

/// Filters a random text before a host with a path or a port: `TOKEN@github.com/acme`. The `/` or the `:` shows that
/// the text is not an email address.
fn tokens_before_hosts(text: &str) -> Cow<'_, str> {
    let is_mail = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
    let mut edits = Edits::new(text);
    for (at, _) in text.match_indices('@') {
        let before = part(text, 0, at);
        let rest = before.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
        if at - rest.len() < SHORTEST_RANDOM || rest.ends_with(is_mail) {
            continue;
        }
        let after = from(text, at + 1);
        let host = run(after, |byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-')
        });
        let is_url = host > 0 && matches!(byte_at(after, host), Some(b'/' | b':'));
        if is_url && is_random(from(before, rest.len())) {
            edits.replace(rest.len(), at, FILTERED);
        }
    }
    edits.finish()
}

/// Filters the password of a login with no scheme that the rules of the server do not find: `//ana:hunter2@proxy` and
/// `ana:x9@db:5432`. The host has no dot, is an IP address, or has a port after it.
fn bare_logins(text: &str) -> Cow<'_, str> {
    let ends_word = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>');
    let mut edits = Edits::new(text);
    let mut offset = 0;
    for word in text.split_inclusive(ends_word) {
        word_logins(&mut edits, offset, word.trim_end_matches(ends_word));
        offset += word.len();
    }
    edits.finish()
}

/// Filters the logins of one word. `offset` is the index of the word in the text.
fn word_logins(edits: &mut Edits<'_>, offset: usize, word: &str) {
    let mut start = 0;
    // The index after the last `@` of a password that has an `@`.
    let mut end = 0;
    while let Some(found) = from(word, start).find('@') {
        let before = part(word, start, start + found);
        let first = start;
        start += found + 1;
        if end < start {
            end = start;
            loop {
                let length = rest_length(from(word, end));
                if length == 0 {
                    break;
                }
                end += length;
            }
        }
        if is_digest(from(word, start)) {
            continue;
        }
        let length = login_length(before, first_bytes(from(word, end), MAX_LOGIN_HOST));
        let login = from(before, before.len() - length);
        let (name, password) = login.split_once(':').unwrap_or((login, ""));
        if length == 0 || login.contains(FILTERED) || (password.is_empty() && !is_random(name)) {
            continue;
        }
        let mut at = first + before.len() - length;
        let has_token = ["", "x", TOKEN_MARK]
            .iter()
            .any(|word| password.eq_ignore_ascii_case(word));
        if !name.is_empty() && !has_token {
            at += name.len() + 1;
        }
        edits.replace(offset + at, offset + end - 1, FILTERED);
        start = end;
    }
}

/// The start of a text, with the number of bytes or less.
fn first_bytes(text: &str, length: usize) -> &str {
    let end = (0..=length.min(text.len()))
        .rev()
        .find(|&end| text.is_char_boundary(end));
    part(text, 0, end.unwrap_or_default())
}

/// The length of the rest of a password that has an `@`, with its last `@`. It is 0 when the text is a host.
fn rest_length(text: &str) -> usize {
    let stop = run(text, |byte| !b"/?#@:[".contains(&byte));
    match byte_at(text, stop) {
        Some(b'@') => return stop + 1,
        Some(b':' | b'[') => {}
        _ => return 0,
    }
    // Here, the text has a `:` or a `[` before each other mark.
    let at = stop + run(from(text, stop), |byte| !b"/?#@".contains(&byte));
    if byte_at(text, at) == Some(b'@') {
        return at + 1;
    }
    if !is_password_colon(text, stop) {
        return 0;
    }
    from(text, stop).find('@').map_or(0, |found| stop + found + 1)
}

/// True when a password can start after the `:` at the index. It is not the `:` of a port or of a scheme.
fn is_password_colon(text: &str, index: usize) -> bool {
    if byte_at(text, index) != Some(b':') {
        return false;
    }
    let rest = from(text, index + 1);
    let port = run(rest, |byte| byte.is_ascii_digit());
    if (1..=MAX_PORT_DIGITS).contains(&port) {
        let end = port + run(from(rest, port), |byte| byte == b'\\');
        if byte_at(rest, end).is_some_and(|byte| b"/,;)]}".contains(&byte)) {
            return false;
        }
    }
    !starts_url(rest.as_bytes(), 0, false)
}

/// The length of the login before an `@`, or 0. `after` starts with the host.
fn login_length(before: &str, after: &str) -> usize {
    let is_full = is_full_host(after);
    // The rules of the server do not read a password that ends with `:`.
    let is_server = is_server(after) || (is_full && before.ends_with(':'));
    if !is_server && before.ends_with(['[', '(', '/']) {
        // The `@` of an XPath: `//ns:item[@id=1]` and `//ns:item/@id`.
        return 0;
    }
    let last = before.rsplit(['/', '?', '#']).next().unwrap_or_default();
    if last.contains(':')
        && let Some(link) = part(before, 0, before.len() - last.len()).strip_suffix('/')
        && link.trim_end_matches('\\').ends_with('/')
    {
        // `//name:password`
        return last.len();
    }
    if !is_full && let Some(start) = link_start(before) {
        // The password has a `/`, a `?` or a `#`.
        return before.len() - start;
    }
    if !is_server {
        return 0;
    }
    let has_port = port_length(after, run(after, is_server_byte)) > 0;
    // These marks before an `@` show code or a list, and not a password: `f(first:int,@second)`.
    let is_code = before.ends_with([',', ';', '(', '[', '{']);
    let mut index = before.len() - last.len();
    while index < before.len() {
        let end = index + run(from(before, index), is_user_byte);
        let has_password = byte_at(before, end + 1).is_some_and(|byte| byte != b'\\');
        if end > index && byte_at(before, end) == Some(b':') && has_password {
            let name = part(before, index, end);
            let is_word = NO_USER_NAMES.iter().any(|word| name.eq_ignore_ascii_case(word));
            let is_number = name.bytes().all(|byte| byte.is_ascii_digit());
            if has_port || (!is_code && !is_number && !is_word) {
                return before.len() - index;
            }
        }
        index = end + 1;
    }
    0
}

/// A character of the name in `name:password@host`.
fn is_user_byte(byte: u8) -> bool {
    is_word_or_join(byte) || !byte.is_ascii() || b".%+~]".contains(&byte)
}

/// A character of a host or of the name of a container.
fn is_server_byte(byte: u8) -> bool {
    is_word_or_join(byte) || byte == b'.'
}

/// The index after the `//` of the first `//name:password`.
fn link_start(text: &str) -> Option<usize> {
    let mut index = 0;
    while let Some(found) = from(text, index).find('/') {
        let first = index + found;
        index = first + 1;
        if first > 0 && byte_at(text, first - 1) == Some(b'/') {
            continue;
        }
        let second = index + run(from(text, index), |byte| byte == b'\\');
        if byte_at(text, second) != Some(b'/') {
            continue;
        }
        let start = second + 1;
        let colon = start + run(from(text, start), |byte| !b"/?#@:[".contains(&byte));
        if is_password_colon(text, colon) && colon + 1 < text.len() {
            return Some(start);
        }
        index = start;
    }
    None
}

/// True when the text starts with a host that shows a login before it: an IP address, `localhost`, or a name with a
/// port.
fn is_server(text: &str) -> bool {
    let is_address = |byte: u8| byte.is_ascii_hexdigit() || matches!(byte, b':' | b'.');
    if let Some(inner) = text.strip_prefix('[') {
        let length = run(inner, is_address);
        return part(inner, 0, length).contains(':') && byte_at(inner, length) == Some(b']');
    }
    if part(text, 0, run(text, is_address)).contains("::") {
        return true;
    }
    let length = run(text, is_server_byte);
    let name = part(text, 0, length);
    let host = name.strip_suffix('.').unwrap_or(name);
    let is_number = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.');
    if logins::is_host(host) && (is_number(host) || host.eq_ignore_ascii_case("localhost")) {
        return true;
    }
    let port = port_length(text, length);
    (1..=MAX_PORT_DIGITS).contains(&port)
        && !is_version_name(name)
        && !is_number(name)
        && !byte_at(text, length + 1 + port).is_some_and(is_word)
}

/// The number of digits of the port after a host that ends at the index.
fn port_length(text: &str, index: usize) -> usize {
    if index == 0 || byte_at(text, index) != Some(b':') {
        return 0;
    }
    run(from(text, index + 1), |byte| byte.is_ascii_digit())
}

/// True when the text starts with a domain with no port. The text before its `@` can be the name of an email address.
fn is_full_host(text: &str) -> bool {
    EMAIL_HOST
        .find(text)
        .is_some_and(|host| port_length(text, host.end()) == 0)
}

/// True for a name that starts with a version, for example `1.0.0` in `utils@1.0.0:12`. A version is not a host.
fn is_version_name(name: &str) -> bool {
    let name = name.strip_prefix('v').unwrap_or(name);
    let name = name.strip_prefix('V').unwrap_or(name);
    let is_digit = |byte: u8| byte.is_ascii_digit();
    let (mut length, mut count) = (0, 0);
    loop {
        let number = run(from(name, length), is_digit);
        if number == 0 {
            return false;
        }
        length += number;
        count += 1;
        if byte_at(name, length) != Some(b'.') || !byte_at(name, length + 1).is_some_and(is_digit) {
            break;
        }
        length += 1;
    }
    if byte_at(name, length) == Some(b'.') {
        length += 1 + run(from(name, length + 1), |byte| byte.is_ascii_alphabetic());
    }
    count > 1 && !byte_at(name, length).is_some_and(|byte| byte == b'.' || is_word(byte))
}

/// True for the digest of an image after an `@`: `nginx:1.25@sha256:abcdef`.
fn is_digest(text: &str) -> bool {
    text.strip_prefix("sha").is_some_and(|rest| {
        let length = run(rest, |byte| byte.is_ascii_digit());
        length > 0 && byte_at(rest, length) == Some(b':')
    })
}

/// What a text after a name in a source line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Secret,
    /// A value of the name, but not a secret.
    Value,
    /// A text that can itself be the name of the next text.
    Name,
}

/// A text in quotes in a source line.
struct Argument {
    start: usize,
    end: usize,
    /// A `:` or a `=>` follows, so the text is a key or the end of a list: `"type": "password", "label": "x"`.
    is_key: bool,
}

/// Filters a text in quotes after the name of a secret in a source line: `error!("failed", "api_token", "abc123")` and
/// `.header("X-Api-Key", "abc123")`. The name is a text in quotes, and a comma is between the two. The quotes stay.
fn arguments<'a>(text: &'a str, rules: Rules<'_>) -> Cow<'a, str> {
    let work = Work::of(text);
    let source = Source::new(text, &work);
    let mut edits = Edits::new(text);
    let mut index = 0;
    // The name is a name in the data of the app. There, `key` and `code` are usual names.
    let rules = Rules {
        place: Place::Data,
        ..rules
    };
    while let Some(comma) = source.find(index, source.len(), |byte| byte == b',') {
        if source.is_over() {
            break;
        }
        let name = argument_before(text, source, index, comma);
        index = comma + 1;
        if name.is_empty() || !rules.has_argument(name) {
            continue;
        }
        let argument = argument_after(text, source, index);
        if source.is_over() {
            break;
        }
        let Some(Argument { start, end, is_key }) = argument else {
            continue;
        };
        let kind = if is_key {
            Kind::Name
        } else {
            rules.argument(name, part(text, start, end))
        };
        if kind == Kind::Secret {
            edits.replace(start, end, FILTERED);
        }
        // A long text is not a name, so the rule does not read it again.
        if kind != Kind::Name || end - start > MAX_PARENT {
            index = end;
        }
    }
    if source.is_over() {
        edits.replace(index, text.len(), FILTERED);
    }
    edits.finish()
}

/// The text in quotes before a comma when it is one word. It is empty when there is no such text. A sentence is not a
/// name.
fn argument_before<'a>(text: &'a str, source: Source<'_>, start: usize, comma: usize) -> &'a str {
    let is_name = |byte: u8| is_word_or_join(byte) || b".$:[]".contains(&byte);
    let end = comma - source.back(start, comma, |byte| byte.is_ascii_whitespace());
    let Some(end) = end.checked_sub(1).filter(|&end| end > start) else {
        return "";
    };
    let Some(&quote) = source.get(end).filter(|&&byte| is_quote(byte)) else {
        return "";
    };
    let end = end - source.back(start, end, |byte| byte == b'\\');
    let first = end - source.back(start, end, is_name);
    if first <= start || source.get(first - 1) != Some(&quote) {
        return "";
    }
    part(text, first, end)
}

/// The text in the quotes at the index. Go has raw texts in backticks, and Rust has `b"x"`, `r"x"` and `r#"x"#`.
fn argument_after(text: &str, source: Source<'_>, index: usize) -> Option<Argument> {
    let skip_space = |index: usize| index + source.run(index, |byte| byte.is_ascii_whitespace());
    let mut start = skip_space(index);
    if source.get(start) == Some(&b'&') {
        start += 1;
    }
    let prefix = source.run(start, |byte| b"rbfucRBFUC".contains(&byte));
    let hashes = source.run(start + prefix, |byte| byte == b'#');
    let is_raw = hashes > 0 || part(text, start, start + prefix).contains(['r', 'R']);
    start += prefix + hashes;
    let quote = Quote::at(source, start)?;
    if prefix > 2 || hashes > MAX_HASHES {
        return None;
    }
    start += quote.len();
    let end = if is_raw || quote.byte == b'`' {
        let close = format!("{}{}", char::from(quote.byte), "#".repeat(hashes));
        let end = from(text, start).find(&close).map_or(text.len(), |found| start + found);
        source.count(end.saturating_sub(start));
        end
    } else {
        string_end(source, start, quote)
    };
    let next = skip_space(end + quote.len() + hashes);
    let next = source.get(next..).unwrap_or_default();
    Some(Argument {
        start,
        end,
        is_key: next.starts_with(b":") || next.starts_with(b"=>"),
    })
}

/// True for the usual name of a secret, for example `X-Api-Key`. Each of its words is in `SECRET_NAME_WORDS`, so
/// `mysecret` is not such a name.
fn has_name_words(text: &str) -> bool {
    text.len() <= MAX_PARENT
        && !text.bytes().any(|byte| byte.is_ascii_digit())
        && keys::split_key(text, true)
            .split(|c: char| !c.is_ascii_lowercase())
            .filter(|word| !word.is_empty())
            .all(|word| SECRET_NAME_WORDS.contains(&word))
}

/// True for a text that is one URL.
fn is_url(text: &str) -> bool {
    let is_scheme = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-');
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && !text.contains(char::is_whitespace)
        && from(text, run(text, is_scheme))
            .strip_prefix("://")
            .is_some_and(|rest| !rest.is_empty())
}

impl Scrubber {
    /// Applies the rules of a URL to a body that is one URL, for example `https://a.test/callback?code=x`.
    pub(super) fn url_body<'a>(&self, body: &'a str) -> Cow<'a, str> {
        let url = body.trim();
        if self.is_sdk
            && is_url(url)
            && let Cow::Owned(clean) = self.url(url, "")
        {
            return Cow::Owned(body.replacen(url, &clean, 1));
        }
        Cow::Borrowed(body)
    }
}

impl Rules<'_> {
    /// True for a key that can have a random text that is a secret: `key` and `code` in the data of the app. There,
    /// most values are usual, for example `cart:42`.
    pub(super) fn is_random_name(self, key: &str, parent: &str) -> bool {
        self.scrubber.is_sdk
            && self.place == Place::Data
            && keys::is_code_or_key(key)
            && keys::default_rule(key, parent) == Secret::Common
            && !self.scrubber.allowed.contains(&exact_key(key))
    }

    /// Filters a secret in the name of a parameter. A text with no `=` is also such a name, and a client can send a
    /// token with the content type of a form.
    pub(super) fn query_name<'a>(self, name: &'a str, decoded: &str) -> Cow<'a, str> {
        match self.text(name, "") {
            Cow::Borrowed(_) if decoded != name && self.text(decoded, "") != decoded => Cow::Owned(FILTERED.to_owned()),
            clean => clean,
        }
    }

    /// Filters each value of a query that is an object, when the value has a percent-encoded secret:
    /// `Bearer%20abc.def-123456`.
    pub(super) fn encoded_fields(self, value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(|item| self.encoded_fields(item)),
            Value::Object(map) => map.values_mut().for_each(|value| self.encoded_fields(value)),
            Value::String(text) if self.has_encoded_secret(text) => FILTERED.clone_into(text),
            _ => {}
        }
    }

    fn has_encoded_secret(self, text: &str) -> bool {
        let mut text = Cow::Borrowed(text);
        for _ in 0..ENCODED_LEVELS {
            let decoded = decode(&text).into_owned();
            if decoded == text {
                return false;
            }
            if matches!(self.text(&decoded, ""), Cow::Owned(_)) {
                return true;
            }
            text = Cow::Owned(decoded);
        }
        false
    }

    /// True when the text after this name in a source line can be a secret.
    fn has_argument(self, name: &str) -> bool {
        self.text_rule(name) != Secret::No || self.is_random_name(name, "")
    }

    /// Tells what a text after a name in a source line is. `has_argument` is true for the name.
    fn argument(self, name: &str, value: &str) -> Kind {
        let is_empty_scheme = || {
            value.split_once(' ').is_some_and(|(scheme, token)| {
                // `"Authorization", "Bearer " + token`
                is_scheme(scheme) && matches!(token, "" | FILTERED)
            })
        };
        match self.text_rule(name) {
            Secret::No if is_random(value) => Kind::Secret,
            Secret::No => Kind::Name,
            Secret::Unclear if !Facts::of(name, "", false).is_secret_text(value) => Kind::Value,
            _ if has_name_words(value) && self.rule(value, "") != Secret::No => Kind::Name,
            _ if value == FILTERED || (is_plain_text(value) && (value.is_empty() || !self.has_app_word(name))) => {
                Kind::Value
            }
            _ if is_empty_scheme() => Kind::Value,
            _ => Kind::Secret,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::json;

    use super::super::work::peak;
    use super::*;
    use crate::event::Event;

    /// A random text and a password with no known form. Each has two parts, so that a scanner of secrets does not
    /// report it.
    const RANDOM: &str = concat!("zq9XkT2m", "VbR7pLs4Wd8N");
    const PASSWORD: &str = concat!("Zq7Rk2", "Lm9Xp4");

    fn scrubber(words: &[&str], allowed: &[&str]) -> Scrubber {
        let texts = |words: &[&str]| words.iter().map(ToString::to_string).collect::<Vec<_>>();
        Scrubber::new(&texts(words), &texts(allowed))
    }

    fn scrub(scrubber: &Scrubber, event: Value) -> Value {
        let mut event: Event = serde_json::from_value(event).unwrap();
        scrubber.scrub(&mut event);
        serde_json::to_value(event).unwrap()
    }

    /// A text of the app after the rules.
    fn note(text: &str) -> String {
        let event = scrub(&scrubber(&[], &[]), json!({"extra": {"note": text}}));
        event["extra"]["note"].as_str().unwrap().to_owned()
    }

    /// A source line after the rules. `iban` is a word of the app.
    fn line(text: &str) -> String {
        let event = json!({"stacktrace": {"frames": [{"file": "a.rs", "context": {"line": text}}]}});
        let event = scrub(&scrubber(&["iban"], &[]), event);
        let line = &event["stacktrace"]["frames"][0]["context"]["line"];
        line.as_str().unwrap().to_owned()
    }

    #[test]
    fn a_random_text() {
        let hash = "0123456789abcdef".repeat(2);
        for text in [
            RANDOM,
            &hash,
            concat!("4/0AX4Xf", "Whzq9XkT2mVbR7"),
            &format!("0.AXoA{RANDOM}.AgABAAEAAAD"),
            &format!("12|{RANDOM}"),
            concat!("base64:zq9X/kT2mVb", "+R7pLs4Wd8Nq1Zx3CzQ7Wm2Tk9Rb4Vx8="),
            concat!("qL9+/x7Zk3P", "/a8Vd1Tm2Yw=="),
        ] {
            assert!(is_random(text), "{text} is random");
        }
        for text in [
            "",
            "E1234",
            "23000",
            "hunter2",
            "users.email_unique",
            "uploads/aB3dE5fG7hJ9kL2mN4.jpg",
            "App\\Http\\Controllers\\OrderV2Controller",
            "7c9e6679-7425-40de-944b-e07fc1f90ae7",
            "orders:7c9e6679-7425-40de-944b-e07fc1f90ae7",
            "2026-12-28T10:00:00.123456+00:00",
            "cart:42",
            "user.name",
            "ArrowDown",
            "PBKDF2SHA1PasswordHasher",
            "================",
            "github.com/gin-gonic/gin@v1.10.0",
            &format!("{RANDOM} x"),
        ] {
            assert!(!is_random(text), "{text} is not random");
        }
    }

    #[test]
    fn the_rule_for_a_random_text_obeys_the_options() {
        let text = format!("{{\"key\":\"{RANDOM}\"}}");
        let filtered = "{\"key\":\"[Filtered]\"}";
        for (words, allowed, key, expected) in [
            (&[][..], &[][..], FILTERED, filtered),
            (&[], &["key"], RANDOM, text.as_str()),
            (&["key"], &["KEY"], FILTERED, filtered),
        ] {
            let event = scrub(
                &scrubber(words, allowed),
                json!({"extra": {"key": RANDOM, "text": text}}),
            );
            assert_eq!(
                event["extra"],
                json!({"key": key, "text": expected}),
                "{words:?} {allowed:?}"
            );
        }
    }

    #[test]
    fn the_server_does_not_have_these_rules() {
        let line = "f(\"password\", \"x\")";
        let event = json!({
            "extra": {"key": RANDOM, "login": format!("admin:{PASSWORD}@proxy:8080")},
            "exceptions": [{"type": "E", "frames": [{"file": "a.rs", "context": {"line": line}}]}],
        });
        let actual = scrub(&Scrubber::of_the_server(false), event.clone());
        assert_eq!(actual["extra"], event["extra"]);
        assert_eq!(actual["exceptions"][0]["frames"][0]["context"]["line"], line);
    }

    #[test]
    fn a_login_with_no_scheme() {
        for (text, expected) in [
            ("admin:{}@proxy:8080", "admin:[Filtered]@proxy:8080"),
            ("//admin:{}@proxy/a", "//admin:[Filtered]@proxy/a"),
            ("a:{}@[::1]:80, b:{}@c:80", "a:[Filtered]@[::1]:80, b:[Filtered]@c:80"),
            ("//admin:a#b@{}@proxy:80", "//admin:[Filtered]@proxy:80"),
            ("\u{e9}//admin:{}@proxy", "\u{e9}//admin:[Filtered]@proxy"),
            (
                "\u{2028}admin:{}@db-1:80\u{2028}",
                "\u{2028}admin:[Filtered]@db-1:80\u{2028}",
            ),
            ("//admin:X-OAuth-Basic@proxy", "//[Filtered]@proxy"),
        ] {
            assert_eq!(note(&text.replace("{}", PASSWORD)), expected);
        }
        for text in [
            "admin:x9@proxy",
            "admin:@proxy:80",
            "user:42@node1:",
            "a:b@v1.0:80",
            "a:b@10:30",
            "a:b@proxy:123456",
            "a:b@proxy:80x",
            "a:b@localhost-1",
            "a:b@sha256:1",
            "C:\\a@b:80",
            "//a:80/b@c",
            "//a:b[@c",
            "@",
            ":@",
            "a:@",
            "://@",
            "to:b@localhost",
            "f(a:b,@c)",
        ] {
            assert_eq!(note(text), text);
        }
    }

    #[test]
    fn a_text_after_the_name_of_a_secret_in_a_source_line() {
        for (text, expected) in [
            ("f(\"iban\", \"true\")", "f(\"iban\", \"[Filtered]\")"),
            (
                "f(\"db.password\", \"x\", \"y\")",
                "f(\"db.password\", \"[Filtered]\", \"y\")",
            ),
            ("f('password' ,\t'it\\'s x')", "f('password' ,\t'[Filtered]')"),
            (
                "f(\"password\", br##\"a\"#b\"##, 1)",
                "f(\"password\", br##\"[Filtered]\"##, 1)",
            ),
            (
                "f(\"a\", \"password\", \"x\")",
                "f(\"a\", \"password\", \"[Filtered]\")",
            ),
            ("f(\"password\", r\"x", "f(\"password\", r\"[Filtered]"),
        ] {
            assert_eq!(line(text), expected);
        }
        for text in [
            "f(\"password\", x, \"y\")",
            "f(\"password\", None)",
            "f(\"password\"",
            "\"password\",",
            ",",
            "\",",
            "\"\",",
            "f(\"a b password\", \"x\")",
            "f(\"password\", rust\"x\")",
            "f(\"password\", \"secret\", \"token\")",
            "f(\"author\", \"x\")",
            "f(\"password\", \"Bearer \")",
            "f(\"key\", \"a\", \"code\", \"b\")",
        ] {
            assert_eq!(line(text), text);
        }
    }

    #[test]
    fn a_body_that_is_a_url() {
        for (text, expected) in [
            ("https://a.test/?code=x9", "https://a.test/?code=[Filtered]"),
            (
                "\n https://a.test/?code=x9\r\n",
                "\n https://a.test/?code=[Filtered]\r\n",
            ),
        ] {
            let event = scrub(&scrubber(&[], &[]), json!({"request": {"body": text}}));
            assert_eq!(event["request"]["body"], expected);
        }
        for text in [
            "",
            "https://",
            "://a",
            "1a://b",
            "https://a b",
            "a:b",
            "https:/a",
            "\u{e9}a://b",
        ] {
            assert!(!is_url(text), "{text}");
        }
    }

    /// The parts of a hostile text.
    const PARTS: [&str; 39] = [
        "a",
        ":",
        "@",
        "/",
        "//",
        "%",
        "%25",
        "%40",
        "a:",
        "a@",
        "a:b@",
        "//a:",
        "#",
        "://a@",
        "\\",
        "?",
        "[",
        "1:",
        "%2F%2Fa%3A",
        "a:b/@",
        "a.co@",
        "a:b@c:80 ",
        "//a:b@c",
        "1.",
        "a://b:@",
        "::",
        "\u{2028}",
        "\"key\":{",
        "\"key\":[\"a\",",
        "key='key=\"",
        "code=:",
        "\"password\",\"",
        "\"password\", 'a',",
        "\"password\", r#\"",
        "\"token\",\"token\",",
        "\"a\",r#\"",
        "\"key\",r#\"",
        "\"password\",r#\"password\",",
        "\\\"key\\\":{\\\"a\\\":",
    ];

    /// Applies the rules that read a text of this kind.
    fn read(text: &str) {
        let scrubber = Scrubber::new(&[], &[]);
        let rules = scrubber.rules(Place::Data);
        let _ = values(Cow::Borrowed(text), text, rules);
        let _ = values(Cow::Borrowed(text), text, rules.of_source());
    }

    #[test]
    fn no_hostile_text_is_read_many_times() {
        for first in PARTS {
            for second in PARTS {
                let unit = format!("{first}{second}");
                let text = unit.repeat(384_usize.div_ceil(unit.len()));
                let reads = peak::with_limit(usize::MAX, || read(&text));
                assert!(reads <= 1000, "{unit:?} is read {reads} times, in hundredths");
            }
        }
    }

    #[test]
    fn a_text_over_the_limit_keeps_no_secret() {
        let text = format!("key=a,key={RANDOM}");
        peak::with_limit(1, || {
            assert!(!note(&text).contains(RANDOM));
        });
        let text = format!("f(\"password\", \"{PASSWORD}\")");
        peak::with_limit(1, || {
            assert!(!line(&text).contains(PASSWORD));
        });
    }

    /// The rules for a login have no count of their reads, so this test measures the time.
    #[test]
    fn the_time_does_not_grow_faster_than_the_text() {
        // The test reads the small text 8 times. So a linear rule needs the same time for the two, and a quadratic
        // rule needs 8 times as much for the large one. Another program can stop a measurement, but it cannot make
        // one faster. So the test keeps the fastest time of each text. It measures 3 times or more, because one slow
        // time of the small text can hide a quadratic rule.
        let time = |text: &str, times: usize| {
            let start = Instant::now();
            (0..times).for_each(|_| read(text));
            start.elapsed()
        };
        let is_linear = |small: &str, large: &str| {
            let start = Instant::now();
            let (mut fastest_small, mut fastest_large) = (Duration::MAX, Duration::MAX);
            for round in 1.. {
                fastest_small = fastest_small.min(time(small, 8));
                fastest_large = fastest_large.min(time(large, 1));
                let is_fast = fastest_large < 3 * fastest_small + Duration::from_millis(2);
                if round >= 3 && (is_fast || start.elapsed() > Duration::from_secs(20)) {
                    return is_fast;
                }
            }
            false
        };
        for part in PARTS {
            for end in ["", "@", "/@", "@a:1"] {
                let text = |length: usize| format!("{}{end}", part.repeat(length / part.len()));
                let (small, large) = (text(2_000), text(16_000));
                assert!(is_linear(&small, &large), "{part:?} {end:?}");
            }
        }
    }
}
