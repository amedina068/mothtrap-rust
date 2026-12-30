//! The tests of the server for the rules, with the events in the shape of the protocol, and the tests of the rules
//! that only an SDK has.

use serde_json::json;

use super::*;
use crate::event::{Event, limits};

impl Scrubber {
    /// The default rules of the server.
    pub(super) fn defaults() -> Self {
        Self::of_the_server(false)
    }

    pub(super) fn with_hidden_emails(self, hide: bool) -> Self {
        Self {
            emails: if hide { Emails::Everywhere } else { Emails::Stay },
            ..self
        }
    }
}

/// An event with these fields.
pub(super) fn event(fields: Value) -> Event {
    serde_json::from_value(fields).unwrap()
}

fn scrub(scrubber: &Scrubber, mut event: Event) -> Value {
    scrubber.scrub(&mut event);
    serde_json::to_value(event).unwrap()
}

#[test]
fn the_default_rules_match_the_pii_fixture() {
    let raw = event(json!({
        "message": {"formatted": "Card 4111 1111 1111 1111 failed"},
        "request": {
            "query": "token=abc&page=2",
            "headers": {"Authorization": "Bearer x", "X-Csrf-Token": "y", "Accept": "a"},
            "cookies": {"theme": "dark"},
            "body": {"user": {"password": "p", "email": "ana@example.com"}, "amount": 4_111_111_111_111_111u64},
        },
        "extra": {"client_secret": "s", "retry": 1},
        "user": {"email": "ana@example.com", "data": {"session_id": "1"}},
        "contexts": {"billing": {"stripe_secret": "x", "plan": "pro"}},
    }));

    let scrubbed = scrub(&Scrubber::defaults(), raw);

    assert_eq!(scrubbed["message"]["formatted"], "Card [Filtered] failed");
    assert_eq!(scrubbed["request"]["query"], "token=[Filtered]&page=2");
    assert_eq!(scrubbed["request"]["headers"]["Authorization"], FILTERED);
    assert_eq!(scrubbed["request"]["headers"]["X-Csrf-Token"], FILTERED);
    assert_eq!(scrubbed["request"]["headers"]["Accept"], "a");
    assert_eq!(scrubbed["request"]["cookies"]["theme"], FILTERED);
    assert_eq!(scrubbed["request"]["body"]["user"]["password"], FILTERED);
    // An email address tells who has the error.
    assert_eq!(scrubbed["request"]["body"]["user"]["email"], "ana@example.com");
    // Rule 4 does not apply to numbers.
    assert_eq!(scrubbed["request"]["body"]["amount"], 4_111_111_111_111_111_u64);
    assert_eq!(scrubbed["extra"]["client_secret"], FILTERED);
    assert_eq!(scrubbed["extra"]["retry"], 1);
    // The fields of `user` other than `user.data` stay.
    assert_eq!(scrubbed["user"]["email"], "ana@example.com");
    assert_eq!(scrubbed["user"]["data"]["session_id"], FILTERED);
    assert_eq!(scrubbed["contexts"]["billing"]["stripe_secret"], FILTERED);
    assert_eq!(scrubbed["contexts"]["billing"]["plan"], "pro");
}

#[test]
fn hyphens_spaces_and_case_do_not_hide_a_key() {
    let raw = event(json!({
        "request": {"headers": {
            "X-Api-Key": "k1",
            "X-Access-Key": "k2",
            "X-Session-Id": "k3",
            "X-XSRF-TOKEN": "k4",
            "Accept": "a",
        }},
        "extra": {
            "api-key": "k5",
            "access-key": "k6",
            "private-key": "k7",
            "client-secret": "k8",
            "Client Secret": "k9",
            "PRIVATE KEY": "k10",
            "page": "2",
        },
    }));

    let scrubbed = scrub(&Scrubber::defaults(), raw);

    for header in ["X-Api-Key", "X-Access-Key", "X-Session-Id", "X-XSRF-TOKEN"] {
        assert_eq!(scrubbed["request"]["headers"][header], FILTERED, "{header}");
    }
    assert_eq!(scrubbed["request"]["headers"]["Accept"], "a");
    for key in [
        "api-key",
        "access-key",
        "private-key",
        "client-secret",
        "Client Secret",
        "PRIVATE KEY",
    ] {
        assert_eq!(scrubbed["extra"][key], FILTERED, "{key}");
    }
    assert_eq!(scrubbed["extra"]["page"], "2");
}

#[test]
fn a_word_of_the_app_matches_with_hyphens_and_spaces() {
    let scrubber = Scrubber::new(&["phone_number".to_owned()], &[]);
    let raw = event(json!({"extra": {"Phone-Number": "555-0100", "phone number": "555-0101"}}));

    let scrubbed = scrub(&scrubber, raw);

    assert_eq!(scrubbed["extra"]["Phone-Number"], FILTERED);
    assert_eq!(scrubbed["extra"]["phone number"], FILTERED);
}

#[test]
fn the_query_of_the_request_url_is_scrubbed() {
    let raw = event(json!({
        "request": {"url": "https://shop.example.com/cart/42?api-key=abc&page=2#top"},
    }));

    let scrubbed = scrub(&Scrubber::defaults(), raw);

    assert_eq!(
        scrubbed["request"]["url"],
        "https://shop.example.com/cart/42?api-key=[Filtered]&page=2#top"
    );
}

#[test]
fn the_query_of_a_breadcrumb_url_is_scrubbed() {
    // Fetch, xhr, and http breadcrumbs keep the query in data.url.
    let raw = event(json!({
        "breadcrumbs": [
            {"timestamp": "2026-12-11T10:39:59.000000Z", "level": "info", "type": "http", "category": "fetch", "data": {
                "method": "GET",
                "url": "https://api.example.com/v1/me?access_token=abc&page=2#top",
                "status_code": 200,
            }},
            {"timestamp": "2026-12-11T10:39:59.000000Z", "level": "info", "type": "http", "category": "http", "data": {
                "url": "/callback?code=1&client_secret=s",
                "http.query": "?token=abc&page=2",
            }},
            {"timestamp": "2026-12-11T10:39:59.000000Z", "level": "info", "type": "navigation",
             "data": {"from": "/a", "to": "/b"}},
        ],
    }));

    let scrubbed = scrub(&Scrubber::defaults(), raw);
    let crumbs = &scrubbed["breadcrumbs"];

    assert_eq!(
        crumbs[0]["data"]["url"],
        "https://api.example.com/v1/me?access_token=[Filtered]&page=2#top"
    );
    assert_eq!(crumbs[0]["data"]["status_code"], 200);
    // `code` is the whole key, so it is sensitive (an OAuth code).
    assert_eq!(
        crumbs[1]["data"]["url"],
        "/callback?code=[Filtered]&client_secret=[Filtered]"
    );
    assert_eq!(crumbs[1]["data"]["http.query"], "?token=[Filtered]&page=2");
    assert_eq!(crumbs[2]["data"]["to"], "/b");
}

#[test]
fn the_user_and_the_transaction_stay() {
    // The grouping and the search of the server need these values. An address in a tag also stays with the switch.
    let raw = event(json!({
        "transaction": "/reset-password/a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8",
        "tags": {"session": "abc", "api_key": "k", "customer": "ana@example.com"},
        "user": {"id": "token-42", "email": "ana@example.com"},
    }));

    let scrubber = Scrubber::defaults().with_hidden_emails(true);
    let scrubbed = scrub(&scrubber, raw);

    assert_eq!(
        scrubbed["transaction"],
        "/reset-password/a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8"
    );
    assert_eq!(scrubbed["tags"]["session"], FILTERED);
    assert_eq!(scrubbed["tags"]["api_key"], FILTERED);
    assert_eq!(scrubbed["tags"]["customer"], "ana@example.com");
    assert_eq!(scrubbed["user"]["id"], "token-42");
    assert_eq!(scrubbed["user"]["email"], "ana@example.com");
}

#[test]
fn a_form_body_string_is_scrubbed_as_pairs() {
    // A Node.js app with Express can send the form body as a string.
    let raw = event(json!({
        "request": {
            "method": "POST",
            "headers": {"Content-Type": "application/x-www-form-urlencoded"},
            "body": "email=ana%40example.com&password=hunter2-secret",
        },
    }));

    for (hide, expected) in [
        (false, "email=ana%40example.com&password=[Filtered]"),
        (true, "email=[Filtered]&password=[Filtered]"),
    ] {
        let scrubber = Scrubber::defaults().with_hidden_emails(hide);
        let scrubbed = scrub(&scrubber, raw.clone());
        assert_eq!(scrubbed["request"]["body"], expected);
    }
}

#[test]
fn a_body_string_with_pairs_or_json_is_scrubbed() {
    // No content type, but the string is `k=v&k=v` pairs.
    let raw = event(json!({"request": {"body": "user=ana&api-key=k1&card=4111111111111111"}}));
    let scrubbed = scrub(&Scrubber::defaults(), raw);
    assert_eq!(
        scrubbed["request"]["body"],
        "user=ana&api-key=[Filtered]&card=[Filtered]"
    );

    // A JSON string stays a string, with the parsed object scrubbed.
    let raw = event(json!({"request": {
        "headers": {"content-type": "application/json"},
        "body": "{\"user\":\"ana\",\"password\":\"p\"}",
    }}));
    let scrubbed = scrub(&Scrubber::defaults(), raw);
    assert_eq!(
        scrubbed["request"]["body"],
        "{\"user\":\"ana\",\"password\":\"[Filtered]\"}"
    );

    // Free text is not pairs. Only the card rule applies.
    let raw = event(json!({"request": {"body": "total = 5 & password later"}}));
    let scrubbed = scrub(&Scrubber::defaults(), raw);
    assert_eq!(scrubbed["request"]["body"], "total = 5 & password later");
}

#[test]
fn the_sdk_key_words_match() {
    let scrubber = Scrubber::defaults();
    let input = scrubber.rules(Place::Input);
    // Substring words.
    for key in ["x_signature", "jwt", "Bearer-Token", "PHPSESSID", "SENTRY_DSN"] {
        assert!(input.is_secret(key), "{key}");
    }
    // Whole part words, split at `_`, `.`, `[` and `]`.
    for key in ["sig", "otp_code", "user.pin", "user[sid]", "X-Sig"] {
        assert!(input.is_secret(key), "{key}");
    }
    for key in ["design", "footprint", "spinner", "inside", "signal", "opinion"] {
        assert!(!input.is_secret(key), "{key}");
    }
    // The whole key or its last part only.
    for key in ["code", "Key", "user[code]", "redis.key", "params[key]"] {
        assert!(input.is_secret(key), "{key}");
    }
    for key in [
        "status_code",
        "exit_code",
        "postcode",
        "keyboard",
        "monkey",
        "code.function",
        "key_count",
    ] {
        assert!(!input.is_secret(key), "{key}");
    }
}

#[test]
fn the_sdk_key_words_apply_in_each_place() {
    let raw = event(json!({
        "request": {
            "query": "code=abc&page=2",
            "headers": {"X-Signature": "s1", "Accept": "a"},
            "env": {"SENTRY_LARAVEL_DSN": "https://k@o.example/1"},
        },
        "extra": {"otp": "123456", "pin": "1234", "status_code": 500, "user": {"key": "k"}},
    }));

    let scrubbed = scrub(&Scrubber::defaults(), raw);

    assert_eq!(scrubbed["request"]["query"], "code=[Filtered]&page=2");
    assert_eq!(scrubbed["request"]["headers"]["X-Signature"], FILTERED);
    assert_eq!(scrubbed["request"]["headers"]["Accept"], "a");
    assert_eq!(scrubbed["request"]["env"]["SENTRY_LARAVEL_DSN"], FILTERED);
    assert_eq!(scrubbed["extra"]["otp"], FILTERED);
    assert_eq!(scrubbed["extra"]["pin"], FILTERED);
    assert_eq!(scrubbed["extra"]["status_code"], 500);
    assert_eq!(scrubbed["extra"]["user"]["key"], "k");
}

#[test]
fn the_fields_that_the_dashboard_reads_stay() {
    let raw = event(json!({
        "exceptions": [{
            "type": "E",
            "message": "Request failed with status 500",
            "mechanism": {"type": "generic", "handled": false, "data": {"function": "setTimeout"}},
        }],
        "breadcrumbs": [
            {"timestamp": "2026-12-11T10:39:59.000000Z", "level": "info", "type": "http", "data": {
                "method": "POST", "url": "https://api.example.com/v1/charges", "status_code": 402,
            }},
            {"timestamp": "2026-12-11T10:39:59.000000Z", "level": "info", "type": "navigation",
             "data": {"from": "/cart", "to": "/checkout/77"}},
        ],
        "contexts": {"trace": {"op": "http.server", "data": {
            "code.function": "store", "http.response.status_code": 500,
        }}},
    }));

    let scrubbed = scrub(&Scrubber::defaults(), raw.clone());

    assert_eq!(scrubbed, serde_json::to_value(raw).unwrap());
}

#[test]
fn the_text_rules_apply_to_free_text() {
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2lnbmF0dXJl";
    let key = format!("mts_{}", "0123456789abcdef".repeat(2));
    let raw = event(json!({
        "message": {"formatted": format!("Login failed: password=hunter2 key {key}")},
        "exceptions": [{
            "type": "QueryException",
            "message": "SQLSTATE[23000]: Duplicate entry 'ana@example.com' for key 'users_email_unique'",
        }],
        "breadcrumbs": [{"timestamp": "2026-12-11T10:39:59.000000Z", "level": "info", "type": "default",
            "message": format!("GET /me with Authorization: Bearer {jwt}")}],
        "extra": {"hash": "$2y$10$abcdefghijklmnopqrstuuABCDEFGHIJKLMNOPQRSTUVWXYZ012", "plan": "pro"},
        "request": {"url": format!("https://shop.example.com/me?t={jwt}&page=2")},
    }));

    let scrubbed = scrub(&Scrubber::defaults(), raw);

    assert_eq!(
        scrubbed["message"]["formatted"],
        "Login failed: password=[Filtered] key [Filtered]"
    );
    assert_eq!(
        scrubbed["exceptions"][0]["message"],
        "SQLSTATE[23000]: Duplicate entry 'ana@example.com' for key 'users_email_unique'"
    );
    assert_eq!(
        scrubbed["breadcrumbs"][0]["message"],
        "GET /me with Authorization: Bearer [Filtered]"
    );
    assert_eq!(scrubbed["extra"]["hash"], FILTERED);
    assert_eq!(scrubbed["extra"]["plan"], "pro");
    // A JWT in the query of a URL, under a key that is not sensitive.
    assert_eq!(
        scrubbed["request"]["url"],
        "https://shop.example.com/me?t=[Filtered]&page=2"
    );
}

#[test]
fn token_like_path_parts_of_a_url_are_filtered() {
    let token = "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8";
    let uuid = "0f9c3b52-7a1e-4d3c-9b8a-1c2d3e4f5a6b";
    let raw = event(json!({
        "request": {
            "url": format!("https://ana:hunter2@shop.example.com/reset/{token}?page=2#top"),
            "headers": {"Referer": format!("https://shop.example.com/verify/{token}/{uuid}")},
        },
        "breadcrumbs": [
            {"timestamp": "2026-12-11T10:39:59.000000Z", "level": "info", "type": "http",
             "data": {"url": format!("/invite/{token}")}},
            {"timestamp": "2026-12-11T10:39:59.000000Z", "level": "info", "type": "http",
             "data": {"url": format!("/orders/{uuid}/items/42")}},
        ],
    }));

    let scrubbed = scrub(&Scrubber::defaults(), raw);

    assert_eq!(
        scrubbed["request"]["url"],
        "https://ana:[Filtered]@shop.example.com/reset/[Filtered]?page=2#top"
    );
    assert_eq!(
        scrubbed["request"]["headers"]["Referer"],
        format!("https://shop.example.com/verify/[Filtered]/{uuid}")
    );
    assert_eq!(scrubbed["breadcrumbs"][0]["data"]["url"], "/invite/[Filtered]");
    // A UUID and a short id stay.
    assert_eq!(
        scrubbed["breadcrumbs"][1]["data"]["url"],
        format!("/orders/{uuid}/items/42")
    );
}

#[test]
fn a_url_with_many_fragments_does_not_fill_the_stack() {
    let scrubber = Scrubber::defaults();
    let url = format!("https://a.test/{}?token=hunter2", "#/a".repeat(100_000));
    let scrubbed = scrubber.url(&url, "");
    assert!(scrubbed.ends_with("?token=[Filtered]"));
}

#[test]
fn a_url_with_nothing_to_filter_is_not_copied() {
    let scrubber = Scrubber::defaults();
    for url in [
        "https://shop.example.com/checkout/77?page=2#top",
        "/orders/0f9c3b52-7a1e-4d3c-9b8a-1c2d3e4f5a6b",
        "https://example.com",
    ] {
        assert!(matches!(scrubber.url(url, ""), Cow::Borrowed(_)), "{url}");
    }
}

#[test]
fn a_free_form_cookie_key_is_filtered() {
    let raw = event(json!({
        "extra": {"cookie": "laravel_session=abc", "request_cookies": {"a": "1"}},
        "contexts": {"client": {"cookie_enabled": true}},
    }));

    let scrubbed = scrub(&Scrubber::defaults(), raw);

    assert_eq!(scrubbed["extra"]["cookie"], FILTERED);
    assert_eq!(scrubbed["extra"]["request_cookies"], FILTERED);
    assert_eq!(scrubbed["contexts"]["client"]["cookie_enabled"], true);
}

#[test]
fn a_word_of_the_app_is_a_part_of_a_key() {
    let scrubber = Scrubber::new(&["iban".to_owned(), "phone".to_owned()], &[]);
    let raw = event(json!({
        "extra": {"IBAN": "DE00", "user": {"phone_number": "555-0100"}, "plan": "pro"},
        "request": {"body": {"mobile_phone": "555-0101"}},
    }));

    let scrubbed = scrub(&scrubber, raw);
    assert_eq!(scrubbed["extra"]["IBAN"], FILTERED);
    assert_eq!(scrubbed["extra"]["user"]["phone_number"], FILTERED);
    assert_eq!(scrubbed["extra"]["plan"], "pro");
    assert_eq!(scrubbed["request"]["body"]["mobile_phone"], FILTERED);
}

#[test]
fn a_json_body_that_does_not_parse_has_its_sensitive_keys_filtered() {
    // The SDK cut the body, so the JSON has no end.
    let raw = event(json!({"request": {"body":
        r#"{"user": "ana", "password" : "hun\"ter2", "auth": {"token": "t1", "n": [1, "}"]}, "api_key": 42, "card": "4111111111111111", "client_secret": "s3cr"#
    }}));

    let scrubbed = scrub(&Scrubber::defaults(), raw);

    assert_eq!(
        scrubbed["request"]["body"],
        r#"{"user": "ana", "password" : "[Filtered]", "auth": {"token": "[Filtered]", "n": [1, "}"]}, "api_key": "[Filtered]", "card": "[Filtered]", "client_secret": "[Filtered]""#
    );
}

#[test]
fn json_text_with_no_sensitive_key_is_not_copied() {
    let scrubber = Scrubber::defaults();
    let keys = |text| json::keys(text, "", true, 0, scrubber.rules(Place::Input));
    assert!(matches!(keys(r#"{"a": "b", "c": [1, 2"#), Cow::Borrowed(_)));
    assert_eq!(keys(r#"{"password": 1}"#), r#"{"password": "[Filtered]"}"#);
    assert_eq!(keys(r#"{"token":"#), r#"{"token":"[Filtered]""#);
}

#[test]
fn the_message_and_its_params_are_scrubbed() {
    let raw = event(json!({
        "message": {
            "formatted": "Charge failed",
            "template": "Charge {} failed with password=hunter2",
            "params": ["4111 1111 1111 1111", {"password": "p", "id": 7}],
        },
        "exceptions": [{
            "type": "E",
            "mechanism": {"type": "generic", "data": {"card": "Card 4111111111111111", "token": "x"}},
        }],
    }));

    let scrubbed = scrub(&Scrubber::defaults(), raw);

    assert_eq!(
        scrubbed["message"]["params"],
        json!([FILTERED, {"password": FILTERED, "id": 7}])
    );
    assert_eq!(
        scrubbed["message"]["template"],
        "Charge {} failed with password=[Filtered]"
    );
    assert_eq!(
        scrubbed["exceptions"][0]["mechanism"]["data"],
        json!({"card": "Card [Filtered]", "token": FILTERED})
    );
}

/// The rules of the SDK, with no word of the app.
fn sdk() -> Scrubber {
    Scrubber::new(&[], &[])
}

fn line(text: &str) -> String {
    let scrubber = sdk();
    let rules = scrubber.rules(Place::Data).of_source();
    rules.text(text, "").into_owned()
}

/// In code, a name such as `token` is most times before an expression. So a value with no quotes is a secret only
/// when it touches the `=`.
#[test]
fn a_source_line_keeps_its_code() {
    for text in [
        r#"let token = request.headers().get("X-Token");"#,
        r#"let password = std::env::var("DB_PASSWORD")?;"#,
        r#"let password = env!("DB_PASSWORD");"#,
        "fn login<'a>(user: &'a str, password: &'a str, token: Option<String>) -> bool {",
        "    password: String,",
        "    pub api_key: Option<&'static str>,",
        "let (name, value) = token.split_once('=').unwrap();",
        r#"let (name, value) = token.split_once("=").unwrap();"#,
        r#"let session = json!({"token": token, "password": password(&db)});"#,
        r#"let url = format!("https://a.test/?token={token}&password={password}");"#,
        r#"db.execute("UPDATE users SET password = $1", &[&password])?;"#,
        r#"command.arg("--token").arg(token);"#,
        r#"if password == other && token != "" {"#,
        "let user = User { password: password.clone(), token };",
        r#"let kind = match token { Token::Bearer => "bearer", _ => "other" };"#,
        r#"headers.insert("Authorization", format!("Bearer {token}"));"#,
        "session_store = 'redis'",
        "token = request.headers.get('X-Token')",
        r#"password = os.environ["DB_PASSWORD"]"#,
        "def login(user, password=None, token: str = DEFAULT) -> None:",
        r#"name, _, value = token.partition("=")"#,
        r#"SESSION = {"token": token, "password": get_password("db")}"#,
        r#"cursor.execute("UPDATE users SET password=%s", [password])"#,
        r#"parser.add_argument("--token", default=None)"#,
    ] {
        assert_eq!(line(text), text);
    }
}

#[test]
fn a_source_line_loses_its_secret() {
    let key = format!("ghp_{}", "a1B2".repeat(9));
    let texts = [
        (r#"let password = "hunter2";"#, r#"let password = "[Filtered]";"#),
        (
            r#"const PASSWORD: &str = "hunter2";"#,
            r#"const PASSWORD: &str = "[Filtered]";"#,
        ),
        (
            r##"let password = r#"hunter2"#;"##,
            r##"let password = r#"[Filtered]"#;"##,
        ),
        (r#"let password = b"hunter2";"#, r#"let password = b"[Filtered]";"#),
        (
            r#"    password: "hunter2".into(),"#,
            r#"    password: "[Filtered]".into(),"#,
        ),
        (
            r#"json!({"password": "hunter2", "user": "ana"})"#,
            r#"json!({"password": "[Filtered]", "user": "ana"})"#,
        ),
        (
            "curl -d token=hunter2 https://a.test",
            "curl -d token=[Filtered] https://a.test",
        ),
        (
            r#"connect("host=db password=hunter2")"#,
            r#"connect("host=db password=[Filtered]")"#,
        ),
        (
            r#"Pool::connect("postgres://app:hunter2@db/x")"#,
            r#"Pool::connect("postgres://app:[Filtered]@db/x")"#,
        ),
        (r#".arg("--password hunter2")"#, r#".arg("--password [Filtered]")"#),
    ];
    for (text, expected) in texts {
        assert_eq!(line(text), expected);
    }
    assert_eq!(line(&format!("let x = \"{key}\";")), "let x = \"[Filtered]\";");
}

/// The address in a text can be the address of another person. In the user, a header, a body and a name, it tells who
/// has the error.
#[test]
fn an_email_address_stays_only_where_it_tells_who_has_the_error() {
    let scrubbed = scrub(
        &sdk(),
        event(json!({
            "message": {"formatted": "No mail to ana@example.com"},
            "exceptions": [{"type": "ana@example.com", "message": "ana%40example.com"}],
            "logger": "ana@example.com",
            "transaction": "GET /users/ana@example.com",
            "tags": {"customer": "ana@example.com"},
            "user": {"id": "ana@example.com", "email": "ana@example.com", "data": {"mail": "ana@example.com"}},
            "extra": {"mail": "to ana@example.com"},
            "request": {
                "headers": {"X-User": "ana@example.com", "Referer": "https://a.test/?q=ana@example.com"},
                "body": {"email": "ana@example.com"},
                "query": {"email": "ana@example.com"},
            },
        })),
    );
    assert_eq!(scrubbed["message"]["formatted"], "No mail to [Filtered]");
    assert_eq!(scrubbed["exceptions"][0]["message"], FILTERED);
    assert_eq!(scrubbed["exceptions"][0]["type"], "ana@example.com");
    assert_eq!(scrubbed["logger"], "ana@example.com");
    assert_eq!(scrubbed["transaction"], "GET /users/[Filtered]");
    assert_eq!(scrubbed["tags"]["customer"], FILTERED);
    assert_eq!(scrubbed["user"]["id"], "ana@example.com");
    assert_eq!(scrubbed["user"]["email"], "ana@example.com");
    assert_eq!(scrubbed["user"]["data"]["mail"], "ana@example.com");
    assert_eq!(scrubbed["extra"], json!({"mail": "to [Filtered]"}));
    assert_eq!(scrubbed["request"]["headers"]["X-User"], "ana@example.com");
    assert_eq!(
        scrubbed["request"]["headers"]["Referer"],
        "https://a.test/?q=[Filtered]"
    );
    assert_eq!(scrubbed["request"]["body"]["email"], "ana@example.com");
    assert_eq!(scrubbed["request"]["query"]["email"], FILTERED);
}

#[test]
fn the_user_keeps_an_id_that_looks_like_a_card() {
    let scrubbed = scrub(
        &sdk(),
        event(json!({"user": {
            "id": "4111111111111111",
            "username": "4111111111111111",
            "name": "4111111111111111",
            "ip_address": "203.0.113.7",
            "data": {"password": "hunter2", "phone": "+52 1 55 1234 5678 90"},
        }})),
    );
    assert_eq!(scrubbed["user"]["id"], "4111111111111111");
    assert_eq!(scrubbed["user"]["username"], "4111111111111111");
    assert_eq!(scrubbed["user"]["name"], FILTERED);
    assert_eq!(scrubbed["user"]["ip_address"], "203.0.113.7");
    assert_eq!(scrubbed["user"]["data"]["password"], FILTERED);

    let scrubber = Scrubber::new(&["ip_address".to_owned()], &[]);
    let scrubbed = scrub(
        &scrubber,
        event(json!({"user": {"id": "7", "ip_address": "203.0.113.7"}})),
    );
    assert_eq!(scrubbed["user"], json!({"id": "7"}));
}

#[test]
fn a_context_with_a_secret_name_keeps_no_value() {
    let scrubbed = scrub(
        &sdk(),
        event(json!({"contexts": {"credentials": {"a": "x", "b": true}, "order": {"id": 7}}})),
    );
    assert_eq!(scrubbed["contexts"]["credentials"], json!({"a": FILTERED, "b": true}));
    assert_eq!(scrubbed["contexts"]["order"], json!({"id": 7}));
}

#[test]
fn an_allowed_name_keeps_its_value_and_a_word_of_the_app_wins() {
    let names = ["token".to_owned(), "iban".to_owned()];
    let scrubber = Scrubber::new(&names[1..], &names);
    let scrubbed = scrub(
        &scrubber,
        event(json!({"extra": {"token": "card 4111111111111111", "iban": "DE00", "password": "p"}})),
    );
    assert_eq!(
        scrubbed["extra"],
        json!({"token": "card [Filtered]", "iban": FILTERED, "password": FILTERED})
    );
}

/// The SDK keeps a text to its limit and the margin, and the rules read both. A secret at the limit does not go out,
/// and also not a secret at the end of the margin.
#[test]
fn no_part_of_a_secret_stays_at_a_cut() {
    let secrets = [
        ("password=hunter2hunter2", "hunter"),
        ("https://ana:hunter2hunter2@db.test/x", "hunter"),
        (r#"{"password": "hunter2 hunter2 hunter2"}"#, "hunter"),
        ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2lnbmF0dXJl", "eyJ"),
        ("card 4111 1111 1111 1111 ok", "4111"),
    ];
    let scrubber = sdk();
    let rules = scrubber.rules(Place::Data);
    for (secret, part) in secrets {
        for limit in [limits::TAG_VALUE, STRING] {
            for end in [limit, limit + MARGIN] {
                for before in end - secret.len() - 4..=end + 1 {
                    let full = format!("{} {secret} tail", "a b ".repeat(before / 4));
                    let kept = value::bounded(&full, limit);
                    let clean = rules.limited(kept, limit, |text| rules.text(text, ""));
                    assert!(clean.chars().count() <= limit, "{limit} {before} {secret}");
                    assert!(!clean.contains(part), "{limit} {before} {clean}");
                }
            }
        }
    }
}

#[test]
fn a_key_with_no_known_end_keeps_no_value() {
    let long = "a_".repeat(KEY);
    let open = "b_".repeat(KEY + MARGIN);
    let mut raw = event(json!({}));
    raw.extra = Map::from_iter([
        (long, json!("x")),
        (value::bounded(&open, KEY).to_owned(), json!("hunter2")),
    ]);
    let scrubbed = scrub(&sdk(), raw);
    let fields = scrubbed["extra"].as_object().unwrap();
    assert_eq!(fields.len(), 2);
    assert!(fields.keys().all(|key| key.chars().count() <= KEY), "{fields:?}");
    assert!(fields.values().any(|value| value == "x"));
    assert!(fields.values().any(|value| value == FILTERED));
}

#[test]
fn a_long_json_body_is_scrubbed_before_the_cut() {
    let body = json!({"password": "hunter2", "note": "n".repeat(5000)}).to_string();
    let scrubbed = scrub(&sdk(), event(json!({"request": {"body": body}})));
    let body = scrubbed["request"]["body"].as_str().unwrap();
    assert!(!body.contains("hunter2"), "{body}");
    assert!(body.starts_with(r#"{"note":"nnn"#), "{body}");
    assert!(body.ends_with("..."));
    assert_eq!(body.chars().count(), STRING);
}

#[test]
fn a_long_url_of_a_breadcrumb_is_scrubbed_before_the_cut() {
    let token = "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8";
    for before in STRING - 60..=STRING + 4 {
        let url = format!("https://a.test/{}/{token}?code=hunter2", "a".repeat(before - 16));
        let scrubbed = scrub(
            &sdk(),
            event(json!({"breadcrumbs": [{"type": "http", "data": {"url": url}}]})),
        );
        let url = scrubbed["breadcrumbs"][0]["data"]["url"].as_str().unwrap();
        assert!(!url.contains("a1b2") && !url.contains("hunter"), "{url}");
        assert!(url.chars().count() <= STRING);
    }
}
