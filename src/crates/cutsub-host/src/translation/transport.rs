// SPDX-License-Identifier: AGPL-3.0-or-later
//! One bounded HTTP request, with host trust/proxy policy and no wire logging.

use cutsub_translation::{
    TranslationError, TranslationErrorKind as Kind,
    transport::{
        HttpRequest, HttpResponse, HttpTransport, check_cancel, is_loopback, validate_destination,
    },
};
use std::{
    io::{self, Read},
    net::{SocketAddr, ToSocketAddrs},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// HTTP supplied by the application, keeping networking out of the translation core.
#[derive(Clone, Copy, Debug, Default)]
pub struct TranslationHttp;
impl HttpTransport for TranslationHttp {
    fn send(
        &self,
        input: HttpRequest,
        cancel: &AtomicBool,
    ) -> Result<HttpResponse, TranslationError> {
        check_cancel(cancel)?;
        validate_destination(&input.url, input.policy)?;
        if !matches!(input.method, "GET" | "POST")
            || input.timeout.is_zero()
            || input.max_response_bytes == 0
            || input.max_response_bytes > 16 * 1024 * 1024
        {
            return Err(error(
                Kind::Configuration,
                "Invalid translation HTTP limits or method.",
            ));
        }
        // ureq debug logging includes full URLs and custom header values.
        // Scope suppression to this worker, preserving all other app logs.
        dispatch(input, cancel, send_private)
    }
}
fn dispatch(
    input: HttpRequest,
    cancel: &AtomicBool,
    operation: impl FnOnce(
        HttpRequest,
        Arc<AtomicBool>,
        Instant,
    ) -> Result<HttpResponse, TranslationError>
    + Send
    + 'static,
) -> Result<HttpResponse, TranslationError> {
    check_cancel(cancel)?;
    let deadline = Instant::now()
        .checked_add(input.timeout)
        .ok_or_else(|| error(Kind::Configuration, "Invalid translation deadline."))?;
    let permit = WorkerPermit::acquire()?;
    let stopped = Arc::new(AtomicBool::new(false));
    let _stop_on_return = StopOnReturn(Arc::clone(&stopped));
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("translation-http".into())
        .spawn(move || {
            let _permit = permit;
            // Proxy discovery and library DNS can block in the operating system.
            // Keep wire tracing suppressed on the worker that actually performs I/O.
            let result = cutsub_log::private_io(|| operation(input, stopped, deadline));
            let _ = send.send(result);
        })
        .map_err(|_| {
            error(
                Kind::Unavailable,
                "The translation HTTP worker could not start.",
            )
        })?;
    loop {
        check_cancel(cancel)?;
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| error(Kind::Timeout, "Translation request timed out."))?;
        match receive.recv_timeout(remaining.min(Duration::from_millis(20))) {
            Ok(result) => {
                check_cancel(cancel)?;
                if Instant::now() >= deadline {
                    return Err(error(Kind::Timeout, "Translation request timed out."));
                }
                return result;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(error(
                    Kind::Unavailable,
                    "The translation HTTP worker stopped.",
                ));
            }
        }
    }
}

// Abandoned OS discovery is allowed to finish, but cannot accumulate unbounded
// threads. Four active batches plus four winding down after cancellation.
static PENDING_WORKERS: AtomicUsize = AtomicUsize::new(0);
struct WorkerPermit;
impl WorkerPermit {
    fn acquire() -> Result<Self, TranslationError> {
        PENDING_WORKERS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < 8).then_some(count + 1)
            })
            .map(|_| Self)
            .map_err(|_| {
                error(
                    Kind::Unavailable,
                    "Earlier translation connections are still closing. Try again shortly.",
                )
            })
    }
}
impl Drop for WorkerPermit {
    fn drop(&mut self) {
        PENDING_WORKERS.fetch_sub(1, Ordering::AcqRel);
    }
}
struct StopOnReturn(Arc<AtomicBool>);
impl Drop for StopOnReturn {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn resolve_destination(
    name: &str,
    cancel: &AtomicBool,
    deadline: Instant,
    lookup: impl FnOnce(&str) -> io::Result<Vec<SocketAddr>>,
) -> io::Result<Vec<SocketAddr>> {
    let active = || {
        if cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Translation cancelled.",
            ));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Translation resolution timed out.",
            ));
        }
        Ok(())
    };
    active()?;
    let result = lookup(name);
    // OS DNS itself cannot be interrupted. A result that arrives after the
    // caller has stopped must never be handed to ureq to open a connection.
    active()?;
    result
}

fn send_private(
    input: HttpRequest,
    cancel: Arc<AtomicBool>,
    deadline: Instant,
) -> Result<HttpResponse, TranslationError> {
    check_cancel(&cancel)?;
    let url = url::Url::parse(&input.url)
        .map_err(|_| error(Kind::Configuration, "Invalid translation endpoint."))?;
    let resolver_cancel = Arc::clone(&cancel);
    let resolver = move |name: &str| {
        resolve_destination(name, &resolver_cancel, deadline, |name| {
            name.to_socket_addrs().map(|addresses| addresses.collect())
        })
    };
    let agent =
        crate::net::translation_agent(&input.url, input.timeout, is_loopback(&url), resolver);
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|time| !time.is_zero())
        .ok_or_else(|| error(Kind::Timeout, "Translation request timed out."))?;
    check_cancel(&cancel)?;
    let mut request = agent.request(input.method, &input.url).timeout(remaining);
    for (name, value) in &input.headers {
        request = request.set(name, value);
    }
    let sent = match input.method {
        "GET" => request.call(),
        _ => request.send_bytes(&input.body),
    };
    check_cancel(&cancel)?;
    let response = match sent {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(failure) => {
            let kind = if Instant::now() >= deadline
                || crate::net::classify(&failure, false) == crate::net::Cause::Timeout
            {
                Kind::Timeout
            } else {
                Kind::Network
            };
            return Err(error(kind, "The translation connection failed."));
        }
    };
    let status = response.status();
    if response
        .header("Content-Length")
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|length| length > input.max_response_bytes)
    {
        return Err(error(
            Kind::InvalidOutput,
            "The translation response exceeds the size limit.",
        ));
    }
    let mut reader = response.into_reader();
    let mut body = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        check_cancel(&cancel)?;
        if Instant::now() >= deadline {
            return Err(error(Kind::Timeout, "Translation request timed out."));
        }
        let count = reader.read(&mut buffer).map_err(|failure| {
            let kind = if matches!(
                failure.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) || Instant::now() >= deadline
            {
                Kind::Timeout
            } else {
                Kind::Network
            };
            error(kind, "The translation response could not be read.")
        })?;
        if count == 0 {
            break;
        }
        if body.len() + count > input.max_response_bytes {
            return Err(error(
                Kind::InvalidOutput,
                "The translation response exceeds the size limit.",
            ));
        }
        body.extend_from_slice(&buffer[..count]);
    }
    check_cancel(&cancel)?;
    Ok(HttpResponse { status, body })
}
fn error(kind: Kind, message: &str) -> TranslationError {
    TranslationError::new(kind, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cutsub_translation::transport::NetworkPolicy;
    use std::{
        collections::BTreeMap,
        sync::{Arc, atomic::Ordering, mpsc},
        thread,
        time::Duration,
    };

    fn input() -> HttpRequest {
        HttpRequest {
            method: "POST",
            url: "http://127.0.0.1:1/".into(),
            headers: BTreeMap::new(),
            body: b"private subtitle".to_vec(),
            timeout: Duration::from_millis(40),
            max_response_bytes: 64,
            policy: NetworkPolicy::LocalOnly,
        }
    }

    #[test]
    fn request_deadline_covers_slow_discovery_and_prevents_a_late_send() {
        let sent = Arc::new(AtomicBool::new(false));
        let marker = Arc::clone(&sent);
        let (done, finished) = mpsc::channel();
        let started = Instant::now();
        let result = dispatch(input(), &AtomicBool::new(false), move |_, cancel, _| {
            // Stand in for uninterruptible OS proxy/DNS discovery.
            thread::sleep(Duration::from_millis(150));
            let result = check_cancel(&cancel).map(|()| {
                marker.store(true, Ordering::Release);
                HttpResponse {
                    status: 200,
                    body: Vec::new(),
                }
            });
            done.send(()).unwrap();
            result
        });
        assert_eq!(result.unwrap_err().kind, Kind::Timeout);
        assert!(started.elapsed() < Duration::from_millis(130));
        finished.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!sent.load(Ordering::Acquire));
    }

    #[test]
    fn cancellation_returns_while_discovery_is_still_blocked() {
        let cancel = AtomicBool::new(false);
        let (entered, discovering) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        thread::scope(|scope| {
            let cancel_signal = &cancel;
            scope.spawn(move || {
                discovering.recv().unwrap();
                cancel_signal.store(true, Ordering::Release);
            });
            let started = Instant::now();
            let mut input = input();
            input.timeout = Duration::from_secs(2);
            let result = dispatch(input, &cancel, move |_, cancel, _| {
                entered.send(()).unwrap();
                thread::sleep(Duration::from_millis(150));
                let result = check_cancel(&cancel).map(|()| HttpResponse {
                    status: 200,
                    body: Vec::new(),
                });
                done.send(()).unwrap();
                result
            });
            assert_eq!(result.unwrap_err().kind, Kind::Cancelled);
            assert!(started.elapsed() < Duration::from_millis(130));
            finished.recv_timeout(Duration::from_secs(2)).unwrap();
        });
    }

    #[test]
    fn resolution_cannot_start_a_connection_after_cancellation_or_deadline() {
        let cancel = AtomicBool::new(false);
        let resolved = resolve_destination(
            "fixture.invalid:443",
            &cancel,
            Instant::now() + Duration::from_secs(1),
            |_| {
                cancel.store(true, Ordering::Release);
                Ok(vec!["127.0.0.1:443".parse().unwrap()])
            },
        );
        assert_eq!(resolved.unwrap_err().kind(), io::ErrorKind::Interrupted);
        let resolved = resolve_destination(
            "fixture.invalid:443",
            &AtomicBool::new(false),
            Instant::now() + Duration::from_millis(10),
            |_| {
                thread::sleep(Duration::from_millis(30));
                Ok(vec!["127.0.0.1:443".parse().unwrap()])
            },
        );
        assert_eq!(resolved.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }
}
