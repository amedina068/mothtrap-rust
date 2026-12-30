//! Makes the frames of a stack.
//!
//! The thread of the app reads only the addresses. The thread of the SDK finds the names and the lines, because the
//! first search can read all the debug data of the program.

use std::borrow::Cow;
use std::fmt;

use crate::event::Frame;
use crate::scope::Place;

/// The newest and the oldest frames that a long stack keeps.
const NEWEST: usize = 200;
const OLDEST: usize = 50;

/// The crates of the standard library.
const STD: [&str; 3] = ["std", "core", "alloc"];

/// The modules of the panic machinery and of the calls around it.
const MACHINERY: [&str; 15] = [
    "backtrace",
    "std::backtrace",
    "std::backtrace_rs",
    "std::panicking",
    "std::panic",
    "std::sys::backtrace",
    "core::panicking",
    "core::ops::function",
    "core::option",
    "core::result",
    "core::convert",
    "anyhow",
    "log",
    "tracing",
    "tracing_core",
];

/// A stack before the search for its names.
pub(crate) struct Stack {
    source: Source,
    /// The place of the capture call or of the panic. It finds the first frame of the app.
    place: Option<Place>,
}

enum Source {
    Addresses(backtrace::Backtrace),
    /// The text of a `std::backtrace::Backtrace`, which has no other public form.
    #[cfg(any(feature = "anyhow", test))]
    Text(String),
    None,
}

impl fmt::Debug for Stack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stack")
            .field("place", &self.place)
            .finish_non_exhaustive()
    }
}

/// One name of an address. A frame with inlined functions has more than one.
#[derive(Clone, Debug, Default)]
struct Symbol {
    name: Option<String>,
    file: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
}

/// The frames, the newest first. `file` has the path of the debug data.
#[derive(Debug, Default)]
pub(crate) struct Frames {
    pub(crate) frames: Vec<Frame>,
    /// The folder of the build, when the stack tells it.
    pub(crate) build_root: Option<String>,
}

impl Stack {
    /// Reads the addresses of the calls.
    pub(crate) fn capture(place: Option<Place>) -> Self {
        Self {
            source: Source::Addresses(backtrace::Backtrace::new_unresolved()),
            place,
        }
    }

    /// A stack with one frame: the place of the capture call.
    pub(crate) fn of_place(place: Place) -> Self {
        Self {
            source: Source::None,
            place: Some(place),
        }
    }

    #[cfg(any(feature = "anyhow", test))]
    pub(crate) fn from_text(text: String) -> Self {
        Self {
            source: Source::Text(text),
            place: None,
        }
    }

    /// Finds the names and the lines.
    pub(crate) fn resolve(self) -> Frames {
        let symbols = match self.source {
            Source::Addresses(mut trace) => {
                trace.resolve();
                symbols(&trace)
            }
            #[cfg(any(feature = "anyhow", test))]
            Source::Text(text) => parse(&text),
            Source::None => Vec::new(),
        };
        frames(symbols, self.place.as_ref())
    }
}

fn symbols(trace: &backtrace::Backtrace) -> Vec<Symbol> {
    trace
        .frames()
        .iter()
        .flat_map(backtrace::BacktraceFrame::symbols)
        .map(|symbol| Symbol {
            // The form `#` has no hash.
            name: symbol.name().map(|name| format!("{name:#}")),
            file: symbol.filename().map(|path| path.to_string_lossy().into_owned()),
            line: symbol.lineno(),
            column: symbol.colno(),
        })
        .collect()
}

/// Reads the text of a `std::backtrace::Backtrace`:
///
/// ```text
///    0: shop::orders::checkout
///              at ./src/orders.rs:12:5
/// ```
#[cfg(any(feature = "anyhow", test))]
fn parse(text: &str) -> Vec<Symbol> {
    let mut symbols: Vec<Symbol> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(place) = line.strip_prefix("at ") {
            if let Some(symbol) = symbols.last_mut() {
                (symbol.file, symbol.line, symbol.column) = parse_place(place);
            }
        } else if let Some((number, name)) = line.split_once(": ")
            && number.bytes().all(|byte| byte.is_ascii_digit())
        {
            symbols.push(Symbol {
                name: Some(name.to_owned()),
                ..Symbol::default()
            });
        }
    }
    symbols
}

/// Reads `./src/orders.rs:12:5`. The path is relative to the current folder.
#[cfg(any(feature = "anyhow", test))]
fn parse_place(place: &str) -> (Option<String>, Option<u32>, Option<u32>) {
    // `C:\shop\main.rs:12` has a `:` in its path, so only a number is a line.
    let number_at_end = |text: &str| {
        let (rest, number) = text.rsplit_once(':')?;
        Some((rest.to_owned(), number.parse::<u32>().ok()?))
    };
    let (file, line, column) = match number_at_end(place) {
        None => (place.to_owned(), None, None),
        Some((rest, last)) => match number_at_end(&rest) {
            None => (rest, Some(last), None),
            Some((file, line)) => (file, Some(line), Some(last)),
        },
    };
    let current = std::env::current_dir().ok();
    let absolute = file
        .strip_prefix("./")
        .zip(current)
        .map(|(rest, folder)| folder.join(rest));
    let file = absolute.map_or(file, |path| path.to_string_lossy().into_owned());
    (Some(file), line, column)
}

fn frames(symbols: Vec<Symbol>, place: Option<&Place>) -> Frames {
    let mut found = Frames::default();
    let mut frames = Vec::new();
    for symbol in symbols {
        let name = symbol.name.as_deref().map(split);
        let (module, function) = name.map_or((None, None), |(module, name)| (module, Some(name)));
        let is_named = |name: &str| function.as_deref() == Some(name);
        if is_named("__rust_end_short_backtrace") {
            // All the frames before it are of the panic machinery.
            frames.clear();
            continue;
        }
        if is_named("__rust_begin_short_backtrace") {
            break;
        }
        let is_empty = function.as_deref().is_none_or(|name| name == "<unknown>") && symbol.file.is_none();
        // `<shop::OrderError as anyhow::context::ext::StdError>::ext_context` has the module of the app.
        let is_anyhow = symbol.name.as_deref().is_some_and(|name| name.contains(" as anyhow::"));
        if is_empty || is_anyhow || module.as_deref().is_some_and(|module| is_in(module, "mothtrap")) {
            continue;
        }
        let frame = Frame {
            function,
            module,
            file: symbol.file,
            line: symbol.line.filter(|line| *line > 0),
            column: symbol.column.filter(|column| *column > 0),
            ..Frame::default()
        };
        // A closure and its function have the same name now.
        let is_same = |last: &Frame| {
            (&last.function, &last.module, &last.file, last.line)
                == (&frame.function, &frame.module, &frame.file, frame.line)
        };
        if !frames.last().is_some_and(is_same) {
            frames.push(frame);
        }
    }
    // The call of `main` or of the closure of the thread.
    while frames
        .last()
        .is_some_and(|frame| is_from(frame, &["core::ops::function"]))
    {
        frames.pop();
    }
    let start = place.and_then(|place| {
        let index = frames.iter().position(|frame| is_at(frame, place))?;
        let file = frames.get(index)?.file.as_deref()?;
        found.build_root = file.strip_suffix(&*place.file).and_then(folder);
        Some(index)
    });
    if let Some(start) = start {
        frames.drain(..start);
    } else {
        let is_machinery = |frame: &&Frame| {
            let is_check = |name: &str| ["unwrap_failed", "expect_failed", "rust_begin_unwind"].contains(&name);
            is_from(frame, &MACHINERY) || frame.function.as_deref().is_some_and(is_check)
        };
        let start = frames.iter().take_while(is_machinery).count();
        // A stack with only these frames tells more than no stack.
        if start < frames.len() {
            frames.drain(..start);
        }
        if let Some(place) = place {
            add_place(&mut frames, place);
        }
    }
    if frames.len() > NEWEST + OLDEST {
        frames.drain(NEWEST..frames.len() - OLDEST);
    }
    found.frames = frames;
    found
}

/// Gives the place to the newest frame of the app, when a release build has no lines.
fn add_place(frames: &mut Vec<Frame>, place: &Place) {
    if frames.iter().any(|frame| frame.file.is_some()) {
        return;
    }
    // The place is in the app, and the newest frames can be of the standard library.
    let is_library = |frame: &Frame| is_from(frame, &STD);
    let index = frames.iter().position(|frame| !is_library(frame)).unwrap_or_else(|| {
        frames.insert(0, Frame::default());
        0
    });
    if let Some(frame) = frames.get_mut(index) {
        frame.file = Some(place.file.clone().into_owned());
        frame.line = Some(place.line).filter(|line| *line > 0);
        frame.column = place.column;
    }
}

/// True when the frame has the line and the file of the place. The place can have a relative path.
fn is_at(frame: &Frame, place: &Place) -> bool {
    let is_file = |file: &str| {
        file.strip_suffix(&*place.file)
            .is_some_and(|folder| folder.is_empty() || folder.ends_with(['/', '\\']))
    };
    frame.line == Some(place.line) && frame.file.as_deref().is_some_and(is_file)
}

fn folder(path: &str) -> Option<String> {
    let path = path.strip_suffix(['/', '\\'])?;
    (!path.is_empty()).then(|| path.to_owned())
}

fn is_from(frame: &Frame, modules: &[&str]) -> bool {
    let module = frame.module.as_deref().unwrap_or_default();
    modules.iter().any(|parent| is_in(module, parent))
}

/// True when `module` is `parent` or is inside it.
pub(crate) fn is_in(module: &str, parent: &str) -> bool {
    module
        .strip_prefix(parent)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// Splits a name into the module and the function.
///
/// | Name | Module | Function |
/// |---|---|---|
/// | `shop::orders::checkout::{{closure}}` | `shop::orders` | `checkout` |
/// | `shop::orders::Cart::total` | `shop::orders` | `Cart::total` |
/// | `<shop::orders::Cart as shop::Price>::total` | `shop::orders` | `<Cart as Price>::total` |
/// | `<alloc::vec::Vec<T> as shop::Total>::total` | `shop` | `<Vec as Total>::total` |
/// | `shop::orders::checkout::async_fn$0` (Windows) | `shop::orders` | `checkout` |
/// | `shop::orders::impl$2::total` (Windows) | `shop::orders` | `total` |
fn split(name: &str) -> (Option<String>, String) {
    let name = without_windows_marks(without_generics(&without_enum_mark(name)));
    let mut parts = segments(&name);
    if parts.len() > 1 && parts.last().is_some_and(|part| is_hash(part)) {
        parts.pop();
    }
    while parts.len() > 1 && parts.last().is_some_and(|part| is_body(part)) {
        parts.pop();
    }
    let Some((first, rest)) = parts.split_first() else {
        return (None, name.clone());
    };
    let Some(inner) = first.strip_prefix('<').and_then(|text| text.strip_suffix('>')) else {
        // The last part is always the function, also with a name in lowercase.
        let is_module = |part: &&&str| part.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
        let count = parts.iter().take(parts.len() - 1).take_while(is_module).count();
        let (module, function) = parts.split_at(count);
        let module = (!module.is_empty()).then(|| module.join("::"));
        return (module, function.join("::"));
    };
    let inner = inner.strip_prefix("impl ").unwrap_or(inner);
    let (kind, of_trait) = match (split_top(inner, " as "), split_top(inner, " for ")) {
        (Some((kind, of_trait)), _) | (None, Some((of_trait, kind))) => (kind, Some(of_trait)),
        (None, None) => (inner, None),
    };
    let (kind_module, kind) = split_path(kind);
    let (trait_module, of_trait) = of_trait.map_or((None, None), |path| {
        let (module, name) = split_path(path);
        (module, Some(name))
    });
    let head = of_trait.map_or_else(|| kind.to_owned(), |of_trait| format!("<{kind} as {of_trait}>"));
    let function = std::iter::once(head.as_str())
        .chain(rest.iter().copied())
        .collect::<Vec<_>>();
    // Only the crate of the type or the crate of the trait can have this code. The server reads the crate in the
    // module, so a type of the standard library with a trait of the app has the module of the trait.
    let is_std = |module: &&str| STD.iter().any(|root| is_in(module, root));
    let of_app = trait_module.filter(|module| kind_module.as_ref().is_some_and(is_std) && !is_std(module));
    let module = of_app.or(kind_module).or(trait_module);
    (module.map(str::to_owned), function.join("::"))
}

/// The module and the name of a path. `&T` and `[T]` have no module.
fn split_path(path: &str) -> (Option<&str>, &str) {
    let is_path = path.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':');
    match path.rsplit_once("::") {
        Some((module, name)) if is_path => (Some(module), name),
        _ => (None, path),
    }
}

/// The parts between `::`, but not inside `<...>`.
fn segments(name: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = name;
    while let Some((part, after)) = split_top(rest, "::") {
        parts.push(part);
        rest = after;
    }
    parts.push(rest);
    parts
}

/// Splits at the first separator that is not inside brackets.
fn split_top<'a>(text: &'a str, separator: &str) -> Option<(&'a str, &'a str)> {
    let mut depth = 0_usize;
    let mut before = ' ';
    for (index, character) in text.char_indices() {
        if depth == 0
            && let Some(after) = text.get(index..)?.strip_prefix(separator)
        {
            return Some((text.get(..index)?, after));
        }
        match character {
            '<' | '(' | '[' | '{' => depth += 1,
            // The arrow of `fn() -> T` closes nothing.
            '>' if before == '-' => {}
            '>' | ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        before = character;
    }
    None
}

/// Removes the arguments of the types: `Cart<i32>` and `total::<i32>`. The names of a build with the old form have
/// no arguments, so the two forms give the same name.
fn without_generics(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut depth = 0_usize;
    let mut before = ' ';
    for character in name.chars() {
        match character {
            // `<` after a name or after `::` opens arguments. At another place it opens `<A as B>`.
            '<' if depth > 0 => depth += 1,
            '<' if before.is_alphanumeric() || before == '_' || (before == ':' && !out.is_empty()) => {
                depth = 1;
                if before == ':' {
                    out.pop();
                    out.pop();
                }
            }
            '>' if depth > 0 && before != '-' => depth -= 1,
            _ if depth > 0 => {}
            _ => out.push(character),
        }
        before = character;
    }
    // Arguments with no end: the name is not in a known form.
    if depth == 0 { out } else { name.to_owned() }
}

/// On Windows, the name of a method of an enum is `enum2$<core::option::Option<u32> >::unwrap`.
fn without_enum_mark(name: &str) -> Cow<'_, str> {
    let inner = name.strip_prefix("enum2$<").and_then(|rest| split_top(rest, ">"));
    inner.map_or(Cow::Borrowed(name), |(kind, rest)| {
        Cow::Owned(format!("{}{rest}", kind.trim_end()))
    })
}

/// Gives a name of Windows the form of the other systems: `pay::closure$0` becomes `pay::{closure#0}`. The number of
/// `impl$2` changes when a person adds a type, and it tells nothing, so this part goes away.
fn without_windows_marks(name: String) -> String {
    if !name.contains('$') {
        return name;
    }
    let plain = |part: &str| match part.split_once('$') {
        Some(("impl", number)) if is_number(number) => None,
        Some((word, number)) if is_number(number) => Some(format!("{{{word}#{number}}}")),
        _ => Some(part.to_owned()),
    };
    segments(&name)
        .into_iter()
        .filter_map(plain)
        .collect::<Vec<_>>()
        .join("::")
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// The names that the compiler gives to code with no name. The code belongs to the function around it.
const BODIES: [&str; 11] = [
    "closure",
    "async_fn",
    "async_block",
    "async_closure",
    "gen_fn",
    "gen_block",
    "gen_closure",
    "async_gen_fn",
    "async_gen_block",
    "async_gen_closure",
    "coroutine",
];

/// `{{closure}}`, or `{closure#0}` in the new form.
fn is_body(part: &str) -> bool {
    let word = part.trim_start_matches('{');
    let word = word.split(['#', '}']).next().unwrap_or(word);
    part.starts_with('{') && BODIES.contains(&word)
}

/// The hash at the end of a name in the old form: `h0123456789abcdef`.
fn is_hash(part: &str) -> bool {
    part.strip_prefix('h')
        .is_some_and(|hash| hash.len() == 16 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_a_module_and_a_function() {
        for (name, module, function) in [
            ("shop::orders::checkout", "shop::orders", "checkout"),
            ("shop::orders::checkout::h0123456789abcdef", "shop::orders", "checkout"),
            ("shop::orders::checkout::{{closure}}", "shop::orders", "checkout"),
            (
                "shop::orders::checkout::{{closure}}::{{closure}}::h0123456789abcdef",
                "shop::orders",
                "checkout",
            ),
            (
                "shop::orders::checkout::{closure#0}::{closure#12}",
                "shop::orders",
                "checkout",
            ),
            (
                "shop::orders::checkout::<shop::Order, fn(i32) -> i32>",
                "shop::orders",
                "checkout",
            ),
            ("shop::orders::Cart::total", "shop::orders", "Cart::total"),
            ("shop::orders::Cart<T>::total", "shop::orders", "Cart::total"),
            ("<shop::orders::Cart>::total", "shop::orders", "Cart::total"),
            (
                "<shop::orders::Cart<alloc::vec::Vec<i32>>>::total::<i32>",
                "shop::orders",
                "Cart::total",
            ),
            (
                "<shop::orders::Cart as shop::Price>::total",
                "shop::orders",
                "<Cart as Price>::total",
            ),
            (
                "<shop::orders::Cart as shop::Price>::total::{closure#0}",
                "shop::orders",
                "<Cart as Price>::total",
            ),
            (
                "<alloc::boxed::Box<F,A> as core::ops::function::FnOnce<Args>>::call_once",
                "alloc::boxed",
                "<Box as FnOnce>::call_once",
            ),
            ("<&T as core::fmt::Debug>::fmt", "core::fmt", "<&T as Debug>::fmt"),
            (
                "<alloc::vec::Vec<T> as shop::Total>::total",
                "shop",
                "<Vec as Total>::total",
            ),
            (
                "<impl shop::Total for alloc::vec::Vec<T>>::total",
                "shop",
                "<Vec as Total>::total",
            ),
            (
                "<shop::Cart as core::fmt::Display>::fmt",
                "shop",
                "<Cart as Display>::fmt",
            ),
            (
                "<T as core::convert::Into<U>>::into",
                "core::convert",
                "<T as Into>::into",
            ),
            (
                "<impl shop::Price for shop::Cart>::total",
                "shop",
                "<Cart as Price>::total",
            ),
            ("shop::orders::_::run", "shop::orders::_", "run"),
            ("shop::orders::pay::{async_fn#0}", "shop::orders", "pay"),
            (
                "shop::orders::pay::{async_fn#0}::{async_block#1}",
                "shop::orders",
                "pay",
            ),
            // The names of Windows.
            ("shop::orders::Cart::add<u8>", "shop::orders", "Cart::add"),
            ("shop::orders::checkout::closure$0", "shop::orders", "checkout"),
            ("shop::orders::pay::async_fn$0", "shop::orders", "pay"),
            ("shop::orders::pay::async_fn$0::async_block$0", "shop::orders", "pay"),
            ("shop::orders::impl$2::total", "shop::orders", "total"),
            ("shop::orders::impl$1::add::closure$0<u8>", "shop::orders", "add"),
            ("std::rt::lang_start::closure$0<tuple$<> >", "std::rt", "lang_start"),
            (
                "core::ops::function::FnOnce::call_once<void (*)(),tuple$<> >",
                "core::ops::function",
                "FnOnce::call_once",
            ),
            (
                "enum2$<core::option::Option<ref$<str$> > >::unwrap",
                "core::option",
                "Option::unwrap",
            ),
            (
                "enum2$<core::result::Result<u32,enum2$<shop::Fault> > >::expect<u32>",
                "core::result",
                "Result::expect",
            ),
            ("shop::main", "shop", "main"),
        ] {
            assert_eq!(split(name), (Some(module.to_owned()), function.to_owned()), "{name}");
        }
        for name in ["main", "__libc_start_main", "_start", "a<b", ""] {
            assert_eq!(split(name), (None, name.to_owned()));
        }
    }

    fn symbol(name: &str, file: &str, line: u32) -> Symbol {
        Symbol {
            name: Some(name.to_owned()),
            file: Some(file.to_owned()).filter(|file| !file.is_empty()),
            line: Some(line).filter(|line| *line > 0),
            column: None,
        }
    }

    fn names(found: &Frames) -> Vec<&str> {
        found
            .frames
            .iter()
            .filter_map(|frame| frame.function.as_deref())
            .collect()
    }

    fn place(file: &'static str, line: u32) -> Place {
        Place {
            file: file.into(),
            line,
            column: Some(9),
        }
    }

    #[test]
    fn a_panic_starts_at_the_code_of_the_app() {
        let library = "/rustc/0123/library/std/src/x.rs";
        let symbols = vec![
            symbol(
                "backtrace::capture::Backtrace::new_unresolved",
                "/r/registry/src/i/backtrace-0.3/src/x.rs",
                1,
            ),
            symbol("mothtrap::panic::install::{{closure}}", "/r/mothtrap/src/panic.rs", 1),
            symbol("std::panicking::rust_panic_with_hook", library, 1),
            symbol("std::sys::backtrace::__rust_end_short_backtrace", library, 1),
            symbol("__rustc::rust_begin_unwind", library, 1),
            symbol("core::panicking::panic_fmt", library, 1),
            symbol("core::option::expect_failed", library, 1),
            symbol("core::option::Option<T>::expect", library, 1),
            symbol("shop::orders::checkout::{{closure}}", "/build/shop/src/orders.rs", 12),
            symbol("shop::orders::checkout", "/build/shop/src/orders.rs", 12),
            symbol("shop::main", "/build/shop/src/main.rs", 3),
            symbol("core::ops::function::FnOnce::call_once", library, 1),
            symbol("std::sys::backtrace::__rust_begin_short_backtrace", library, 1),
            symbol("std::rt::lang_start", library, 1),
            symbol("main", "", 0),
        ];
        let found = frames(symbols.clone(), Some(&place("src/orders.rs", 12)));
        assert_eq!(names(&found), ["checkout", "main"]);
        assert_eq!(found.build_root.as_deref(), Some("/build/shop"));
        // A release build has no lines, so the place gives the line of the newest frame of the app.
        let without = |symbol: Symbol| Symbol {
            file: None,
            line: None,
            ..symbol
        };
        let symbols: Vec<_> = symbols.into_iter().map(without).collect();
        let found = frames(symbols, Some(&place("src/orders.rs", 12)));
        assert_eq!(names(&found), ["checkout", "main"]);
        let frame = &found.frames[0];
        assert_eq!(
            (frame.file.as_deref(), frame.line, frame.column),
            (Some("src/orders.rs"), Some(12), Some(9))
        );
    }

    #[test]
    fn a_program_with_no_names_has_the_place() {
        let found = frames(Vec::new(), Some(&place("src/orders.rs", 12)));
        assert_eq!(found.frames.len(), 1);
        assert_eq!(found.frames[0].file.as_deref(), Some("src/orders.rs"));
        assert!(frames(Vec::new(), None).frames.is_empty());
        assert_eq!(Stack::of_place(place("src/a.rs", 1)).resolve().frames.len(), 1);
    }

    #[test]
    fn a_long_stack_keeps_its_two_ends() {
        let symbols = (0..1000)
            .map(|index| symbol(&format!("shop::f{index}"), "/a.rs", index + 1))
            .collect();
        let found = frames(symbols, None);
        assert_eq!(found.frames.len(), 250);
        let names = names(&found);
        assert_eq!(
            (names[0], names[199], names[200], names[249]),
            ("f0", "f199", "f950", "f999")
        );
    }

    #[test]
    fn the_code_between_the_error_and_the_app_does_not_go_out() {
        let before = [
            "anyhow::error::<impl anyhow::Error>::from_std",
            "<core::num::error::ParseIntError as anyhow::context::ext::StdError>::ext_context",
            "<shop::OrderError as anyhow::context::ext::StdError>::ext_context",
            "<core::result::Result<T,E> as anyhow::Context<T,E>>::context",
            "<T as core::convert::From<T>>::from",
            "<T as core::convert::Into<U>>::into",
            "<core::result::Result<T,F> as core::ops::try_trait::FromResidual<core::result::Result<I,E>>>::from_residual",
            "core::result::Result<T,E>::map_err",
        ];
        for app in [
            "<alloc::vec::Vec<T> as shop::Total>::total",
            "<shop::Cart as core::convert::From<T>>::from",
        ] {
            let symbols = before.iter().chain([&app]).map(|name| symbol(name, "", 0)).collect();
            assert_eq!(names(&frames(symbols, None)), [split(app).1]);
        }
    }

    #[test]
    fn reads_the_text_of_a_backtrace() {
        let text = "   0: anyhow::error::<impl anyhow::Error>::msg\n             at /r/anyhow-1/src/x.rs:27:14\n   \
                    0: <shop::OrderError as anyhow::context::ext::StdError>::ext_context\n   0: \
                    <core::result::Result<T,F> as core::ops::try_trait::FromResidual<E>>::from_residual\n   \
                    1: shop::orders::checkout\n             at ./src/orders.rs:12:5\n   2: shop::main\n             \
                    at C:\\shop\\main.rs:7\n   3: main\n";
        let found = Stack::from_text(text.to_owned()).resolve();
        assert_eq!(names(&found), ["checkout", "main", "main"]);
        let frame = &found.frames[0];
        let file = std::env::current_dir().unwrap().join("src/orders.rs");
        assert_eq!(frame.file.as_deref(), file.to_str());
        assert_eq!((frame.line, frame.column), (Some(12), Some(5)));
        let frame = &found.frames[1];
        assert_eq!(
            (frame.file.as_deref(), frame.line),
            (Some("C:\\shop\\main.rs"), Some(7))
        );
        assert!(
            Stack::from_text("disabled backtrace".into())
                .resolve()
                .frames
                .is_empty()
        );
    }

    #[test]
    fn reads_the_stack_of_this_test() {
        let found = Stack::capture(None).resolve();
        // The frames of this crate do not go out, and the test runs in it.
        assert!(
            found
                .frames
                .iter()
                .all(|frame| !frame.module.as_deref().unwrap_or("").starts_with("mothtrap"))
        );
    }
}
