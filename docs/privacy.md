# Privacy

[Privacy defaults](../README.md#privacy-defaults) has the short list. This page has the rules of the scrubber.

## The user

[Identify the user](../README.md#identify-the-user) has the main rules.

- The user that your code gives goes out complete. The SDK takes away only the credentials: the rules for the keys and the values of this page apply, but not the rule for email addresses.
- The digits of `id` and of `username` are never a card number. A field with the name of a phone, for example `phone` or `mobile_number`, has the same rule if its value looks like a phone number.
- The SDK finds no user itself.
- The events of a request have the IP address of the client. To turn it off, set `send_user_ip(false)`, or add `ip_address` to `scrub_fields`.
- After `set_user(None)`, the event has only the IP address of the request.

## The request

- `Authorization`, `Cookie`, `Set-Cookie` and `Proxy-Authorization` go out only if you add them to `request_headers`.
- `X-Forwarded-For` goes out only with its name in `request_headers`.
- A long part of a URL path becomes `[Filtered]`: 32 or more letters, digits, `-` and `_`, with one digit or more. A UUID stays. A shorter token stays. If your routes have short tokens, remove them in `before_send`.

## Keys that the scrubber filters

The SDK has the rules of the Mothtrap server, and some more. The tests of the SDK run the cases of the server.

The value of a sensitive key becomes `[Filtered]`. Upper case, `-`, `_` and camel case make no difference, for example `dbPass`.

| Rule | Words |
|---|---|
| The key contains the word | `password`, `token`, `secret`, `session`, `cookie`, `signature`, `jwt`, `bearer`, `sessid`, `credential`, `passcode`, `access_code` and more |
| The word is a whole part of the key, for example `otp_code` | `sig`, `otp`, `pin`, `sid`, `cvc` |
| The key contains the word, but not in a usual name such as `className` or `goodsNumber` | `ssn`, `dsn` |
| The word is the last part of the key | `pass` |
| The word is the whole key or its last part, for example `user[code]` | `clave`. In the request, also `code` and `key` |

These values stay:

- `true`, `false`, `null` and an empty value.
- The value of a usual key, for example `author`, `className`, `possession`, `secretary`, `status_code`, `error.code` and `sort[key]`. The file [`tests/fixtures/keys.json`](../tests/fixtures/keys.json) has more examples.
- The value of a key that tells about a secret, when the value looks like no secret. Examples are `token_type: "bearer"`, `max_tokens: 4096` and `session_driver: "redis"`. If the value looks like a token, it becomes `[Filtered]`.
- In an object such as `session` or `auth`, the fields that are not sensitive.
- `code` and `key` in the data that your app writes, for example in `extra`. If the value is a random text of 16 or more characters, or a hash of 32 or more characters, it becomes `[Filtered]`.

`scrub_fields` adds words. `scrub_allow` keeps the exact name of a key, and upper case, `-` and `_` do not count. If a name is in both options, the scrubber filters it. The rules for the values still apply to an allowed key.

## Values that the scrubber filters

These rules apply to each text of the event, also to the log messages and the source lines.

- Card numbers: 13 to 19 digits with a correct check digit.
- Email addresses. In the user, in the headers and in the fields of a request body, an email address stays. But the scrubber filters it in `Referer`, in `Origin` and in a body that is a text. The names that your app gives also keep it, for example `logger`, `server_name` and the names of keys.
- `Bearer` tokens, `Basic` credentials, JSON Web Tokens, Mothtrap keys, and bcrypt and Argon2 hashes.
- The password in a URL. `https://ana:password@host` becomes `https://ana:[Filtered]@host`. A token in the place of the user also becomes `[Filtered]`, for example in `https://TOKEN:x-oauth-basic@github.com`.
- The password of a login with no scheme, for example in `user:password@db.example.com`, `admin:password@proxy:8080` and `//admin:password@proxy`. The text `queue:emails@redis` stays.
- The secret in a webhook URL of Slack, Discord, Telegram, Zapier, Make, Microsoft Teams or Google Chat.
- The keys of Stripe, OpenAI, Anthropic, GitHub, AWS, Slack, Google and GitLab, and private keys in PEM form, also with no END line.
- The value after a sensitive key: `key=value`, `"key": "value"`, `<password>x</password>`, `--password=x` and `--password x`.
- The value in `password: value1`, when it looks like a secret. So `Invalid password: too short` stays.
- The value of a placeholder with a sensitive name, for example `{password}`.
- The sensitive keys of a text that is JSON, also when the JSON is cut or is in a JSON string.
- A percent-encoded secret in the request, for example `next=https%3A%2F%2Fh.test%2F%3Ftoken%3DTOKEN` in a query.

In a source line, the scrubber filters the known tokens and the password in a URL. It also filters `name=value` with no space around the `=`, and a text in quotes after `=` or `:`. For example, it filters the text of `let password = "x"`. It also filters a text in quotes after the name of a secret and a comma, for example in `.header("X-Api-Key", "abc123")`.

If the scrubber stops with an error, the SDK sends the event with no text. The type of the error and its frames stay.

## What the scrubber does not find

- A secret with no known form, for example `the password is x`.
- A login with no scheme and no port before a host with no dot, for example `admin:x@proxy`.
- A token of less than 32 characters in a URL path.
- A value in a table, for example in CSV text.
- The user name in a URL with a password, if the name does not look like a token.
- The value of a percent-encoded key in a text that is not in the request, for example `token%3DTOKEN` in a log message.

Remove these values in `before_send`.

The Mothtrap server applies its own rules to each event.
