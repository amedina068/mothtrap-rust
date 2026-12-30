# Event data

## Limits

- A value stops at depth 5, at 1,024 characters for each text and at 100 keys for each map or list. The SDK never builds more than these limits in memory.
- The SDK stops the `Serialize` code of your type at the limit, so a list with no end is no problem. All the levels of one value have 2,500 values at most.
- An event has 1 MiB at most. If it is larger, the SDK removes data in this order: the request body, the old breadcrumbs, `extra` and the source lines.
- The SDK drops a capture inside `before_send`, `Display`, `Debug` and `Serialize`.

## The type of an error

| Error | Type | Module |
|---|---|---|
| A struct `shop::cart::CartError` | `CartError` | `shop::cart` |
| A variant of an enum | `OrderError::NotFound` | `shop::orders` |
| A type of the standard library, for example `std::io::Error` | `std::io::Error` | `std::io` |
| A `dyn Error` or a source | The first name in its `Debug` output, for example `NotFound` | |
| A `dyn Error` with no name in its `Debug` output | `Error` | |

Rust does not keep the name of a type behind a `dyn Error`. So the SDK reads the start of the `Debug` output, 128 characters at most. If your app can capture the concrete type, the group in Mothtrap has a better name.

## Sources

The SDK sends the sources of an error, 10 exceptions at most. Only the first exception has frames, because a source has no stack.

## One error, one event

Many apps capture an error and also log it. The second capture sends nothing when all these conditions are true:

- The error, or an error in its sources, is the same object with the same type and the same text.
- The same scope captured it less than 1 second before.
- The two captures are at different places in the code.

If your code moves the error to a new place in memory between the two captures, the SDK sends two events. An error with no fields has no address of its own, so it also gives two events.

## Frames

- A release build has names and no lines by default. Set `debug = "limited"` in `[profile.release]` to add the lines. The program file is larger.
- With `debug = "line-tables-only"`, the program file is smaller, but a name has no module and no type: `total` and not `shop::Cart::total`. Each `async fn` then has the name `{async_fn#0}`.
- The function is the name in its module, for example `Cart::total`. A closure has the name of its function.
- The path of a frame of your app is relative to the folder of the build. `abs_path` has the full path.
- A frame of your app has source lines when the source file is on the disk. A frame of another crate or of the standard library has none.
- An entry of `in_app_exclude` wins over an entry of `in_app_include`. If a frame matches no entry, the server decides.
- The SDK removes its own frames and the frames of the panic code.
- An optimized build can put a function into its caller. The debug data still names both functions.

## Contexts

Each event has the contexts `runtime` (the version of `rustc` at build time) and `os`. The features `tracing` and `log` add `fields` and `spans`.

## Tags and fingerprints

- A tag has a key of 64 characters and a value of 200 characters at most. An event has 200 tags at most. The SDK drops a tag with a longer key.
- The SDK sends no fingerprint of its own. `{{ default }}` in `set_fingerprint` is the group that the server makes.
