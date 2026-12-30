//! The rules that choose the events of the app that go out.
//!
//! A rule runs before the SDK reads the stack, so an ignored event costs almost nothing.

use crate::event::Level;
use crate::options::Options;

/// The part of a text that a rule reads. The event keeps no more than this.
const TEXT: usize = 8192;

/// The patterns of one client.
#[derive(Clone, Debug, Default)]
pub(crate) struct Rules {
    min_level: Option<Level>,
    errors: Vec<String>,
    messages: Vec<String>,
    transactions: Vec<String>,
    loggers: Vec<String>,
}

impl Rules {
    pub(crate) fn new(options: &Options) -> Self {
        Self {
            min_level: options.min_level,
            errors: options.ignore_errors.clone(),
            messages: options.ignore_messages.clone(),
            transactions: options.ignore_transactions.clone(),
            loggers: options.ignore_loggers.clone(),
        }
    }

    pub(crate) fn is_too_low(&self, level: Level) -> bool {
        self.min_level.is_some_and(|lowest| level < lowest)
    }

    /// `kind` is the type in the event, for example `OrderError::NotFound`. `module` is its module.
    pub(crate) fn ignores_error(&self, kind: &str, module: Option<&str>) -> bool {
        self.errors.iter().any(|rule| {
            let is_type = |kind: &str| {
                let rest = kind.strip_prefix(rule.as_str());
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
            };
            is_type(kind) || module.is_some_and(|module| is_type(&format!("{module}::{kind}")))
        })
    }

    pub(crate) fn ignores_message(&self, text: &str) -> bool {
        let end = text.char_indices().nth(TEXT).map_or(text.len(), |(end, _)| end);
        let text = text.get(..end).unwrap_or(text);
        self.messages.iter().any(|part| text.contains(part.as_str()))
    }

    pub(crate) fn ignores_transaction(&self, name: &str) -> bool {
        self.transactions.iter().any(|pattern| is_match(pattern, name))
    }

    /// The children of a logger count too: `hyper` matches `hyper::client`.
    pub(crate) fn ignores_logger(&self, name: &str) -> bool {
        self.loggers.iter().any(|pattern| {
            let parents = name.match_indices("::").chain(name.match_indices('.'));
            is_match(pattern, name)
                || parents
                    .filter_map(|(end, _)| name.get(..end))
                    .any(|parent| is_match(pattern, parent))
        })
    }
}

/// Compares a text with a pattern. `*` matches each text, also an empty one.
fn is_match(pattern: &str, text: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(mut text) = text.strip_prefix(first) else {
        return false;
    };
    let mut parts = rest.split('*').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            return text.ends_with(part);
        }
        let Some(start) = text.find(part) else {
            return false;
        };
        text = text.get(start + part.len()..).unwrap_or_default();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_star_matches_each_text() {
        for (pattern, text, result) in [
            ("GET /health", "GET /health", true),
            ("GET /health", "GET /health2", false),
            ("GET /health*", "GET /health2", true),
            ("* /health", "GET /health", true),
            ("GET /*/items/*", "GET /orders/items/1", true),
            ("GET /*/items/*", "GET /orders/1", false),
            ("*", "", true),
            ("a*a", "a", false),
            ("a*b*c", "a-b-b-c", true),
            ("a*b*c", "a-c-b", false),
            ("**", "x", true),
        ] {
            assert_eq!(is_match(pattern, text), result, "{pattern} {text}");
        }
    }

    #[test]
    fn a_type_matches_by_name_by_path_and_by_variant() {
        let rules = |rule: &str| Rules::new(&Options::new().ignore_errors([rule]));
        for rule in [
            "OrderError",
            "OrderError::NotFound",
            "shop::orders::OrderError",
            "shop::orders::OrderError::NotFound",
            "shop",
        ] {
            assert!(
                rules(rule).ignores_error("OrderError::NotFound", Some("shop::orders")),
                "{rule}"
            );
        }
        for rule in ["Order", "OrderError::Late", "orders::OrderError"] {
            assert!(
                !rules(rule).ignores_error("OrderError::NotFound", Some("shop::orders")),
                "{rule}"
            );
        }
    }

    #[test]
    fn the_other_rules() {
        let rules = Rules::new(
            &Options::new()
                .min_level(Level::Error)
                .ignore_messages(["connection reset", " "])
                .ignore_transactions(["GET /health"])
                .ignore_loggers(["hyper", "a.b"]),
        );
        assert!(rules.is_too_low(Level::Warning) && !rules.is_too_low(Level::Critical));
        assert!(rules.ignores_message("the connection reset by peer") && !rules.ignores_message("a b"));
        assert!(rules.ignores_transaction("GET /health") && !rules.ignores_transaction("GET /"));
        assert!(rules.ignores_logger("hyper") && rules.ignores_logger("hyper::client::pool"));
        assert!(rules.ignores_logger("a.b.c") && !rules.ignores_logger("hyper_util") && !rules.ignores_logger("a"));
    }
}
