//! Reads the type, the text and the sources of an error.

use std::any::type_name;
use std::error::Error;
use std::fmt::{self, Debug, Write as _};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use crate::busy::guarded;
use crate::event::{Exception, Mechanism, limits};
use crate::scope::Identity;
use crate::value::{self, Bounded};

/// The characters of a `Debug` output that the SDK reads to find a name.
const HEAD: usize = 128;

/// One error, before it goes into an event.
#[derive(Clone, Debug, Default)]
pub(crate) struct Described {
    /// The type, for example `OrderError::NotFound`.
    pub(crate) kind: String,
    /// The module of the type, for example `shop::orders`.
    pub(crate) module: Option<String>,
    pub(crate) message: Option<String>,
    /// `None` for an error of 0 bytes, because many errors have its address.
    pub(crate) identity: Option<Identity>,
}

/// Describes an error whose type the caller knows, or a `dyn Error`.
pub(crate) fn describe<E: Error + ?Sized>(error: &E) -> Described {
    let name = strip_wrappers(type_name::<E>());
    let head = head(error);
    let (kind, module) = if name.starts_with("dyn ") {
        from_debug(&head)
    } else {
        from_name(name, &head)
    };
    finish(error, kind, module, &head)
}

/// Describes a source. It finds the usual types of the standard library, because their `Debug` output is not
/// always a name.
pub(crate) fn describe_source(error: &(dyn Error + 'static)) -> Described {
    let head = head(error);
    let (kind, module) = known(error).map_or_else(|| from_debug(&head), |name| from_name(name, &head));
    finish(error, kind, module, &head)
}

fn finish<E: Error + ?Sized>(error: &E, kind: String, module: Option<String>, head: &str) -> Described {
    let message = value::display(error, limits::MESSAGE);
    let mut hasher = DefaultHasher::new();
    // The concrete type and `dyn Error` have the same `Debug` output, so the two views of an error are equal.
    (identifier(head), &message).hash(&mut hasher);
    let identity = Identity {
        address: std::ptr::from_ref(error).cast::<()>().addr(),
        text: hasher.finish(),
    };
    Described {
        kind,
        module,
        message,
        identity: (size_of_val(error) > 0).then_some(identity),
    }
}

/// The error and its sources, for an event.
#[derive(Debug, Default)]
pub(crate) struct Chain {
    pub(crate) exceptions: Vec<Exception>,
    pub(crate) identities: Vec<Identity>,
    /// The identity of the first error.
    pub(crate) own: Option<Identity>,
}

/// Reads the sources of an error. The first exception has the mechanism of the capture.
pub(crate) fn chain(first: Described, source: Option<&(dyn Error + 'static)>, mechanism: &Mechanism) -> Chain {
    let mut found = vec![first];
    let mut next = source;
    while let Some(error) = next
        && found.len() < limits::EXCEPTIONS
    {
        found.push(describe_source(error));
        next = source_of(error);
    }
    let has_sources = found.len() > 1;
    let mut chain = Chain {
        own: found.first().and_then(|error| error.identity),
        ..Chain::default()
    };
    for (index, item) in (0_u32..).zip(found) {
        chain.identities.extend(item.identity);
        let mut mechanism = match index {
            0 => mechanism.clone(),
            _ => Mechanism {
                kind: "chained".to_owned(),
                source: Some("source".to_owned()),
                parent_id: Some(index - 1),
                ..Mechanism::default()
            },
        };
        mechanism.exception_id = has_sources.then_some(index);
        chain.exceptions.push(Exception {
            kind: Some(item.kind),
            message: item.message,
            module: item.module,
            mechanism: Some(mechanism),
            frames: Vec::new(),
        });
    }
    chain
}

/// The source of an error. A panic of the app gives `None`.
pub(crate) fn source_of<E: Error + ?Sized>(error: &E) -> Option<&(dyn Error + 'static)> {
    guarded(|| error.source()).flatten()
}

/// Compares the type of the error with a list of types.
macro_rules! known {
    ($error:expr, $($kind:ty),+ $(,)?) => {
        $(if $error.is::<$kind>() { return Some(type_name::<$kind>()); })+
    };
}

fn known(error: &(dyn Error + 'static)) -> Option<&'static str> {
    known!(
        error,
        std::io::Error,
        fmt::Error,
        serde_json::Error,
        std::num::ParseIntError,
        std::num::ParseFloatError,
        std::num::TryFromIntError,
        std::str::Utf8Error,
        std::str::ParseBoolError,
        std::string::FromUtf8Error,
        std::char::ParseCharError,
        std::char::CharTryFromError,
        std::array::TryFromSliceError,
        std::env::VarError,
        std::env::JoinPathsError,
        std::net::AddrParseError,
        std::time::SystemTimeError,
        std::cell::BorrowError,
        std::cell::BorrowMutError,
        std::thread::AccessError,
        std::sync::mpsc::RecvError,
        std::sync::mpsc::RecvTimeoutError,
        std::sync::mpsc::TryRecvError,
        ureq::Error,
        regex::Error,
        uuid::Error,
    );
    None
}

/// `&T`, `Box<T>` and `Arc<T>` are errors when `T` is one. The name of `T` is the useful one.
fn strip_wrappers(mut name: &str) -> &str {
    loop {
        let inner = name
            .strip_prefix("&mut ")
            .or_else(|| name.strip_prefix('&'))
            .or_else(|| {
                ["alloc::boxed::Box<", "alloc::sync::Arc<"]
                    .iter()
                    .find_map(|wrapper| name.strip_prefix(wrapper)?.strip_suffix('>'))
            });
        match inner {
            Some(inner) => name = inner,
            None => return name,
        }
    }
}

/// The type and the module from the full name of a type, for example `shop::orders::OrderError`.
fn from_name(name: &str, head: &str) -> (String, Option<String>) {
    let path = name.split('<').next().unwrap_or(name);
    let (module, short) = path
        .rsplit_once("::")
        .map_or((None, path), |(module, short)| (Some(module), short));
    let mut kind = short.to_owned();
    // A type of the standard library can move from one crate or module to another with a new version of Rust.
    let std = module.and_then(|module| {
        let mut parts = module.split("::");
        matches!(parts.next(), Some("std" | "core" | "alloc")).then(|| match parts.next() {
            Some(part) => format!("std::{part}"),
            None => "std".to_owned(),
        })
    });
    let module = std.as_deref().or(module);
    // Many crates name their type `Error`. The name of the crate makes it clear.
    if short == "Error"
        && let Some(module) = module
    {
        let root = module.split("::").next().unwrap_or(module);
        kind = format!("{}::Error", std.as_deref().unwrap_or(root));
    }
    // `std::io::Error` is not an enum, and its `Debug` output looks like one.
    if name != type_name::<std::io::Error>()
        && let Some(variant) = identifier(head)
        && !variant.contains(':')
        && variant != short
    {
        kind = format!("{kind}::{variant}");
    }
    (kind, module.map(str::to_owned))
}

/// The type from a `Debug` output, for an error whose type is not known.
fn from_debug(head: &str) -> (String, Option<String>) {
    let is_io = ["Os { code: ", "Custom { kind: ", "Kind(", "Error { kind: "]
        .iter()
        .any(|start| head.starts_with(start));
    if is_io {
        return ("std::io::Error".to_owned(), Some("std::io".to_owned()));
    }
    (identifier(head).unwrap_or("Error").to_owned(), None)
}

/// The name at the start of a `Debug` output: `NotFound`, `NotFound(7)` or `NotFound { id: 7 }`.
fn identifier(head: &str) -> Option<&str> {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == ':';
    let end = head.find(|c: char| !is_part(c)).unwrap_or(head.len());
    let (name, rest) = head.split_at(end);
    let is_whole = rest.starts_with('(') || rest.starts_with(" {") || (rest.is_empty() && head.len() < HEAD);
    let short = name.rsplit("::").next()?;
    let is_type = short.starts_with(|c: char| c.is_ascii_uppercase()) && !short.contains(':') && !name.starts_with(':');
    (is_whole && is_type).then_some(name)
}

/// The start of the `Debug` output. The writer stops the output, so the full text is never in memory.
fn head<T: Debug + ?Sized>(value: &T) -> String {
    let mut writer = Bounded::new(HEAD);
    guarded(|| {
        let _ = write!(writer, "{value:?}");
    });
    writer.text
}

#[cfg(test)]
mod tests {
    use std::fmt::Display;
    use std::sync::Arc;

    use super::*;

    #[derive(Debug)]
    enum OrderError {
        NotFound(u64),
        Late { days: u8 },
        Closed,
        Storage(std::io::Error),
    }

    impl Display for OrderError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::NotFound(id) => write!(f, "order {id} not found"),
                Self::Late { days } => write!(f, "{days} days late"),
                Self::Closed => f.write_str("closed"),
                Self::Storage(_) => f.write_str("storage"),
            }
        }
    }

    impl Error for OrderError {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            match self {
                Self::Storage(error) => Some(error),
                _ => None,
            }
        }
    }

    /// An error with a `Debug` output of the app.
    struct Custom(&'static str);

    impl Debug for Custom {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    impl Display for Custom {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("custom")
        }
    }

    impl Error for Custom {}

    fn kind<E: Error + ?Sized>(error: &E) -> String {
        describe(error).kind
    }

    #[test]
    fn a_concrete_type_has_its_name_its_variant_and_its_module() {
        for (error, name) in [
            (OrderError::NotFound(7), "OrderError::NotFound"),
            (OrderError::Late { days: 2 }, "OrderError::Late"),
            (OrderError::Closed, "OrderError::Closed"),
        ] {
            let found = describe(&error);
            assert_eq!(found.kind, name);
            assert_eq!(found.module.as_deref(), Some("mothtrap::error::tests"));
            assert_eq!(found.message, Some(error.to_string()));
            // The wrappers do not change the name.
            assert_eq!(kind(&&error), name);
            assert_eq!(kind(&Box::new(error)), name);
        }
        assert_eq!(kind(&Arc::new(OrderError::Closed)), "OrderError::Closed");
    }

    #[test]
    fn a_debug_output_of_the_app_is_not_always_a_variant() {
        for text in [
            "custom text",
            "Custom text",
            "\"text\"",
            "",
            "[1]",
            "Custom",
            "a::B(1)",
            "Error: x",
        ] {
            assert_eq!(kind(&Custom(text)), "Custom", "{text}");
        }
    }

    #[test]
    fn a_type_with_the_name_error_has_the_name_of_its_crate() {
        let json = serde_json::from_str::<u8>("x").unwrap_err();
        assert_eq!(kind(&json), "serde_json::Error");
        assert_eq!(kind(&fmt::Error), "std::fmt::Error");
        let other = std::io::Error::other("full");
        let system = std::io::Error::from_raw_os_error(2);
        let simple = std::io::Error::from(std::io::ErrorKind::NotFound);
        for error in [other, system, simple] {
            let found = describe(&error);
            assert_eq!(found.kind, "std::io::Error");
            assert_eq!(found.module.as_deref(), Some("std::io"));
            let unknown: &(dyn Error + Send + Sync) = &error;
            assert_eq!(kind(unknown), "std::io::Error");
        }
    }

    #[test]
    fn an_unknown_type_has_the_first_name_of_its_debug_output() {
        let kind = |error: Box<dyn Error>| describe(&*error).kind;
        assert_eq!(kind(Box::new(OrderError::NotFound(7))), "NotFound");
        assert_eq!(kind("a text".into()), "Error");
        assert_eq!(
            kind(Box::new(Custom("reqwest::Error { kind: Request }"))),
            "reqwest::Error"
        );
        assert_eq!(kind(Box::new(Custom("no name"))), "Error");
        assert_eq!(kind(Box::new(Custom("::B"))), "Error");
        assert_eq!(kind(Box::new("x".parse::<u8>().unwrap_err())), "ParseIntError");
        let long: &'static str = Box::leak("A".repeat(500).into_boxed_str());
        assert_eq!(kind(Box::new(Custom(long))), "Error");
    }

    #[test]
    fn a_debug_output_stops_early() {
        struct Endless;
        impl Debug for Endless {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                loop {
                    f.write_str("Endless ")?;
                }
            }
        }
        impl Display for Endless {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                loop {
                    f.write_str("text ")?;
                }
            }
        }
        impl Error for Endless {}
        let found = describe(&Endless);
        assert_eq!(found.kind, "Endless");
        assert_eq!(found.message.unwrap().chars().count(), limits::MESSAGE + value::MARGIN);
    }

    #[test]
    fn an_error_that_panics_still_has_a_type() {
        struct Broken;
        impl Debug for Broken {
            fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
                panic!("a test panic")
            }
        }
        impl Display for Broken {
            fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
                panic!("a test panic")
            }
        }
        impl Error for Broken {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                panic!("a test panic")
            }
        }
        let found = describe(&Broken);
        assert_eq!((found.kind.as_str(), found.message), ("Broken", None));
        let chain = chain(Described::default(), Some(&Broken), &Mechanism::new("generic", true));
        assert_eq!(chain.exceptions.len(), 2);
    }

    #[test]
    fn the_sources_are_chained() {
        let error = OrderError::Storage(std::io::Error::other(OrderError::Closed));
        let chain = chain(describe(&error), error.source(), &Mechanism::new("generic", true));
        let kinds: Vec<_> = chain
            .exceptions
            .iter()
            .filter_map(|item| item.kind.as_deref())
            .collect();
        assert_eq!(kinds, ["OrderError::Storage", "std::io::Error"]);
        let mechanisms = serde_json::to_value(
            chain
                .exceptions
                .iter()
                .map(|item| item.mechanism.clone())
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            mechanisms.unwrap(),
            serde_json::json!([
                {"type": "generic", "handled": true, "exception_id": 0},
                {"type": "chained", "source": "source", "exception_id": 1, "parent_id": 0},
            ])
        );
    }

    #[test]
    fn one_error_has_no_ids_and_a_long_chain_stops() {
        let one = chain(describe(&OrderError::Closed), None, &Mechanism::new("generic", true));
        assert_eq!(one.exceptions[0].mechanism, Some(Mechanism::new("generic", true)));

        #[derive(Debug)]
        struct Endless(Option<Box<Endless>>);
        impl Display for Endless {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("x")
            }
        }
        impl Error for Endless {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                self.0.as_deref().map(|error| error as &(dyn Error + 'static))
            }
        }
        let error = (0..30).fold(Endless(None), |error, _| Endless(Some(Box::new(error))));
        let long = chain(describe(&error), error.source(), &Mechanism::new("generic", true));
        assert_eq!(long.exceptions.len(), 10);
    }

    #[test]
    fn the_two_views_of_an_error_have_one_identity() {
        let error = OrderError::NotFound(7);
        let unknown: &(dyn Error + 'static) = &error;
        let identity = describe(&error).identity;
        assert!(identity.is_some());
        assert_eq!(identity, describe(unknown).identity);
        assert_eq!(identity, describe_source(unknown).identity);
        assert_ne!(identity, describe(&OrderError::NotFound(7)).identity);
        assert_eq!(describe(&fmt::Error).identity, None);
    }
}
