//! A logger for the [`log`](https://docs.rs/log) crate. It wraps the logger of the app.

use std::error::Error;
use std::fmt;

use log::kv::{Key, Value, VisitSource, VisitValue};
use log::{LevelFilter, Log, Metadata, Record, SetLoggerError};

use super::record::{Call, Kind, Source, send};
use crate::busy::{guarded, is_busy};
use crate::client;
use crate::event::Level;
use crate::scope::Place;

/// Gives each log call to the logger of the app, and then to Mothtrap.
///
/// An `error!` becomes an event. A `warn!` and an `info!` become breadcrumbs. You can change both levels.
///
/// ```
/// # struct AppLogger;
/// # impl log::Log for AppLogger {
/// #     fn enabled(&self, _: &log::Metadata<'_>) -> bool { true }
/// #     fn log(&self, _: &log::Record<'_>) {}
/// #     fn flush(&self) {}
/// # }
/// use log::LevelFilter;
/// use mothtrap::integrations::log::SdkLogger;
///
/// // For example, the logger of `env_logger::Builder::from_default_env().build()`.
/// let logger = AppLogger;
/// SdkLogger::new(logger).install(LevelFilter::Info)?;
/// # Ok::<_, log::SetLoggerError>(())
/// ```
///
/// An error in a field gives its type and its sources: `log::error!(error:err = failure; "No payment")`. The macros of
/// `log` need its feature `kv_std` for this form.
pub struct SdkLogger<L> {
    inner: L,
    event_level: LevelFilter,
    breadcrumb_level: LevelFilter,
}

impl<L: Log> SdkLogger<L> {
    /// Wraps the logger of the app.
    pub fn new(logger: L) -> Self {
        Self {
            inner: logger,
            event_level: LevelFilter::Error,
            breadcrumb_level: LevelFilter::Info,
        }
    }

    /// The lowest level that becomes an event. `LevelFilter::Off` makes no event.
    #[must_use]
    pub fn event_level(mut self, level: LevelFilter) -> Self {
        self.event_level = level;
        self
    }

    /// The lowest level that becomes a breadcrumb. `LevelFilter::Off` makes no breadcrumb.
    #[must_use]
    pub fn breadcrumb_level(mut self, level: LevelFilter) -> Self {
        self.breadcrumb_level = level;
        self
    }

    /// Installs the logger. `level` is the lowest level that the logger of the app needs.
    pub fn install(self, level: LevelFilter) -> Result<(), SetLoggerError>
    where
        L: 'static,
    {
        let maximum = level.max(self.event_level).max(self.breadcrumb_level);
        log::set_boxed_logger(Box::new(self))?;
        log::set_max_level(maximum);
        Ok(())
    }

    fn kind(&self, metadata: &Metadata<'_>) -> Option<Kind> {
        if metadata.level() <= self.event_level {
            Some(Kind::Event)
        } else {
            (metadata.level() <= self.breadcrumb_level).then_some(Kind::Breadcrumb)
        }
    }

    fn capture(&self, record: &Record<'_>) {
        let Some(kind) = self.kind(record.metadata()).filter(|_| !is_busy()) else {
            return;
        };
        let Some(client) = client::current().filter(|client| client.is_enabled()) else {
            return;
        };
        client.add_integration("log");
        if client.ignores_logger(record.target()) {
            return;
        }
        let fields = guarded(|| {
            let mut fields = Call::new("log", kind);
            fields.message(record.args());
            // The visitor has no error.
            let _ = record.key_values().visit(&mut fields);
            fields
        });
        let file = record
            .file_static()
            .map(Into::into)
            .or_else(|| record.file().map(|file| file.to_owned().into()));
        let source = Source {
            level: match record.level() {
                log::Level::Error => Level::Error,
                log::Level::Warn => Level::Warning,
                log::Level::Info => Level::Info,
                log::Level::Debug | log::Level::Trace => Level::Debug,
            },
            target: record.target(),
            place: file.zip(record.line()).map(|(file, line)| Place {
                file,
                line,
                column: None,
            }),
            spans: serde_json::Map::new(),
        };
        if let Some(fields) = fields {
            send(&client, fields, source);
        }
    }
}

impl<L> fmt::Debug for SdkLogger<L> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SdkLogger")
            .field("event_level", &self.event_level)
            .field("breadcrumb_level", &self.breadcrumb_level)
            .finish_non_exhaustive()
    }
}

impl<L: Log> Log for SdkLogger<L> {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.kind(metadata).is_some() || self.inner.enabled(metadata)
    }

    fn log(&self, record: &Record<'_>) {
        if self.inner.enabled(record.metadata()) {
            self.inner.log(record);
        }
        self.capture(record);
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

impl<'v> VisitSource<'v> for Call {
    fn visit_pair(&mut self, key: Key<'v>, value: Value<'v>) -> Result<(), log::kv::Error> {
        value.visit(Field {
            name: key.as_str(),
            fields: self,
        })
    }
}

/// Reads one field.
struct Field<'a> {
    name: &'a str,
    fields: &'a mut Call,
}

impl VisitValue<'_> for Field<'_> {
    fn visit_any(&mut self, value: Value<'_>) -> Result<(), log::kv::Error> {
        self.fields.debug(self.name, &format_args!("{value}"));
        Ok(())
    }

    fn visit_null(&mut self) -> Result<(), log::kv::Error> {
        self.fields.insert(self.name, ());
        Ok(())
    }

    fn visit_u64(&mut self, value: u64) -> Result<(), log::kv::Error> {
        self.fields.insert(self.name, value);
        Ok(())
    }

    fn visit_i64(&mut self, value: i64) -> Result<(), log::kv::Error> {
        self.fields.insert(self.name, value);
        Ok(())
    }

    fn visit_f64(&mut self, value: f64) -> Result<(), log::kv::Error> {
        self.fields.insert(self.name, value);
        Ok(())
    }

    fn visit_bool(&mut self, value: bool) -> Result<(), log::kv::Error> {
        self.fields.insert(self.name, value);
        Ok(())
    }

    fn visit_str(&mut self, value: &str) -> Result<(), log::kv::Error> {
        self.fields.text(self.name, value);
        Ok(())
    }

    fn visit_error(&mut self, error: &(dyn Error + 'static)) -> Result<(), log::kv::Error> {
        self.fields.error(self.name, error);
        Ok(())
    }

    fn visit_borrowed_error(&mut self, error: &(dyn Error + 'static)) -> Result<(), log::kv::Error> {
        self.fields.error(self.name, error);
        Ok(())
    }
}
