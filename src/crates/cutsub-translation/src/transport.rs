// SPDX-License-Identifier: AGPL-3.0-or-later
//! Host-supplied HTTP and session credentials. No networking implementation here.

use crate::{TranslationError, TranslationErrorKind as Kind};
use std::{
    collections::BTreeMap,
    fmt,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use url::{Host, Url};

/// A credential held only for an active session, never serializable.
#[derive(Clone)]
pub struct Secret(String);
impl Secret {
    /// Wrap a credential without logging it.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
    /// Access the value only when constructing an authenticated request.
    pub fn expose(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for Secret {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("Secret([redacted])")
    }
}
/// The host resolves opaque references, never project-embedded credentials.
pub trait SecretStore: Send + Sync {
    /// Resolve a reference. Missing credentials are distinct from empty ones.
    fn get(&self, reference: &str) -> Result<Option<Secret>, TranslationError>;
}
/// Permission captured with the job, rechecked by the actual transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkPolicy {
    /// Only loopback endpoints, bypassing proxies and redirects.
    LocalOnly,
    /// The person permitted this online request.
    Online,
}
/// A finite HTTP operation. Its Debug implementation hides all payloads.
pub struct HttpRequest {
    /// GET or POST.
    pub method: &'static str,
    /// Destination, with no URL credentials, fragment or query credentials.
    pub url: String,
    /// Header values may contain session credentials.
    pub headers: BTreeMap<String, String>,
    /// UTF-8 JSON or encoded form, never media.
    pub body: Vec<u8>,
    /// Time remaining in this batch, including response reads.
    pub timeout: Duration,
    /// Maximum decoded response size in bytes.
    pub max_response_bytes: usize,
    /// Required network boundary.
    pub policy: NetworkPolicy,
}
impl fmt::Debug for HttpRequest {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("payload", &"[redacted]")
            .field("policy", &self.policy)
            .finish()
    }
}
/// A bounded response. Provider error messages never echo the body.
pub struct HttpResponse {
    /// HTTP status, including non-success answers.
    pub status: u16,
    /// Response bytes, capped by the host.
    pub body: Vec<u8>,
}
impl fmt::Debug for HttpResponse {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("bytes", &self.body.len())
            .finish()
    }
}
/// Blocking, bounded HTTP. Implementations check cancellation before and after I/O.
pub trait HttpTransport: Send + Sync {
    /// Send once. Do not retry POST or follow redirects implicitly.
    fn send(
        &self,
        request: HttpRequest,
        cancel: &AtomicBool,
    ) -> Result<HttpResponse, TranslationError>;
}
/// Check cancellation without invoking callbacks or falling back.
pub fn check_cancel(cancel: &AtomicBool) -> Result<(), TranslationError> {
    if cancel.load(Ordering::Acquire) {
        Err(TranslationError::new(
            Kind::Cancelled,
            "Translation cancelled.",
        ))
    } else {
        Ok(())
    }
}
/// Parse a service endpoint without permitting credentials hidden in its URL.
pub fn endpoint(raw: &str) -> Result<Url, TranslationError> {
    let parsed = Url::parse(raw).map_err(|_| configuration("The service URL is invalid."))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(configuration(
            "Use an HTTP(S) service URL without URL credentials, query or fragment.",
        ));
    }
    if parsed.scheme() == "http" && !is_loopback(&parsed) {
        return Err(configuration("Remote services require HTTPS."));
    }
    Ok(parsed)
}
/// A literal loopback address or the reserved localhost name, never a suffix match.
pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        _ => false,
    }
}
/// Validate a complete request destination before resolving a proxy or connecting.
pub fn validate_destination(raw: &str, policy: NetworkPolicy) -> Result<(), TranslationError> {
    let url = Url::parse(raw).map_err(|_| configuration("The request URL is invalid."))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || (url.scheme() == "http" && !is_loopback(&url))
        || (policy == NetworkPolicy::LocalOnly && !is_loopback(&url))
    {
        return Err(configuration(
            "This destination is not allowed by the translation network policy.",
        ));
    }
    Ok(())
}
pub(crate) fn configuration(message: &str) -> TranslationError {
    TranslationError::new(Kind::Configuration, message)
}
