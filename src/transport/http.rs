//! Sends one HTTP request.

use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::Value;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use super::proxy;
use crate::busy::guarded;
use crate::{NAME, PROTOCOL, VERSION};

/// A larger body goes out as gzip.
const GZIP_OVER: usize = 1024;
/// The SDK reads no more of an answer. A larger answer is not from Mothtrap.
const MAX_ANSWER: u64 = 64 * 1024;

/// The client of one Mothtrap server.
pub(crate) struct Http {
    agent: ureq::Agent,
    endpoint: String,
    authorization: String,
    timeout: Duration,
    compress: bool,
}

/// The parts of an answer that the SDK reads.
#[derive(Debug, Default)]
pub(super) struct Answer {
    pub(super) status: u16,
    /// `None` for a body that is too large or that is not JSON.
    pub(super) body: Option<Value>,
    pub(super) retry_after: Option<String>,
    pub(super) rate_limits: Option<String>,
    pub(super) location: Option<String>,
}

impl Http {
    pub(crate) fn new(url: &str, key: &str, timeout: Duration, compress: bool) -> Self {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            // The certificates of the operating system. A self-hosted server often has a private CA.
            .root_certs(RootCerts::PlatformVerifier)
            // The app can use another provider, so the SDK does not read the one of the process.
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .build();
        // A wrong proxy must not stop the app. The send then fails, and the log tells it.
        let proxy = proxy::find(url, &|name| std::env::var(name).ok()).and_then(|proxy| ureq::Proxy::new(&proxy).ok());
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .user_agent(format!("{NAME}/{VERSION}"))
            .proxy(proxy)
            .tls_config(tls)
            .build();
        Self {
            agent: config.new_agent(),
            endpoint: format!("{}/api/ingest/v1/batch", url.trim_end_matches('/')),
            authorization: format!("Bearer {key}"),
            timeout,
            compress,
        }
    }

    /// Sends a body of JSON. The error is the cause for the log.
    pub(super) fn post(&self, body: &[u8]) -> Result<Answer, String> {
        // The HTTP client has a few checks that panic.
        guarded(|| self.try_post(body))
            .unwrap_or_else(|| Err("a network error (the HTTP client stopped)".to_owned()))
            .map_err(|cause| cause.replace(&self.authorization, "[Filtered]"))
    }

    fn try_post(&self, body: &[u8]) -> Result<Answer, String> {
        let zipped = (self.compress && body.len() > GZIP_OVER).then(|| gzip(body)).flatten();
        let mut request = self
            .agent
            .post(&self.endpoint)
            .config()
            .timeout_global(Some(self.timeout))
            .build()
            .header("Authorization", &self.authorization)
            .header("Content-Type", "application/json")
            .header("Mothtrap-Protocol", PROTOCOL);
        if zipped.is_some() {
            request = request.header("Content-Encoding", "gzip");
        }
        let mut response = request
            .send(zipped.as_deref().unwrap_or(body))
            .map_err(|error| cause(&error))?;
        let header = |names: &[&str]| {
            let mut values = names
                .iter()
                .filter_map(|name| response.headers().get(*name)?.to_str().ok());
            values.find(|value| !value.trim().is_empty()).map(str::to_owned)
        };
        let mut answer = Answer {
            status: response.status().as_u16(),
            body: None,
            retry_after: header(&["retry-after"]),
            // The second name is the old one.
            rate_limits: header(&["mothtrap-rate-limits", "rustybar-rate-limits"]),
            location: header(&["location"]),
        };
        match response.body_mut().with_config().limit(MAX_ANSWER).read_to_vec() {
            Ok(body) => answer.body = serde_json::from_slice(&body).ok(),
            Err(ureq::Error::BodyExceedsLimit(_)) => {}
            // The server did not end its answer, so the SDK does not know the result.
            Err(error) => return Err(cause(&error)),
        }
        Ok(answer)
    }
}

fn gzip(body: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::with_capacity(body.len() / 4), Compression::new(6));
    encoder.write_all(body).ok()?;
    encoder.finish().ok()
}

fn cause(error: &ureq::Error) -> String {
    let is_timeout = match error {
        ureq::Error::Timeout(_) => true,
        ureq::Error::Io(error) => matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ),
        _ => false,
    };
    if is_timeout {
        "a timeout".to_owned()
    } else {
        format!("a network error ({error})")
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;

    #[test]
    fn gzip_keeps_the_body() {
        let body = b"abc".repeat(1000);
        let zipped = gzip(&body).unwrap();
        assert!(zipped.len() < 200);
        let mut back = Vec::new();
        flate2::read::GzDecoder::new(zipped.as_slice())
            .read_to_end(&mut back)
            .unwrap();
        assert_eq!(back, body);
    }

    #[test]
    fn the_cause_of_an_error() {
        let timed_out = ureq::Error::Io(std::io::ErrorKind::TimedOut.into());
        assert_eq!(cause(&timed_out), "a timeout");
        assert!(cause(&ureq::Error::HostNotFound).starts_with("a network error ("));
    }
}
