//! The model relay of the agent arms (design decision 4): the only route out
//! of an agent's jail, and the reason the key never enters it.
//!
//! It has two halves:
//! - In the jail, `lakeija-evals agent-relay` ([`run_jail_side`]) listens on
//!   the jail's own loopback, copies each TCP connection to a Unix socket
//!   bound into the jail, runs the agent as its child and exits with the
//!   child's code.
//! - On the host, [`Relay`] serves that socket, one per attempt: a small
//!   HTTP/1.1 proxy to the real model endpoint. It forwards only paths under
//!   the endpoint's base path (403 otherwise), replaces the auth headers with
//!   the real key, streams both bodies, counts the `POST`s and answers 429
//!   past the turn limit.
//!
//! The base URL and the key live only in the harness's memory. The relay
//! logs nothing, stores no body, and its [`RelayReport`] holds only numbers.
//! Neither half has a timeout of its own: the attempt's wall time is the
//! only limit.

use std::convert::Infallible;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::{TcpListener, UnixListener, UnixStream};
use tokio::task::JoinSet;

use crate::jail::exit_code;

/// The pause after a failed `accept`.
const ACCEPT_BACKOFF: std::time::Duration = std::time::Duration::from_millis(20);

/// The body of the relay's answers: the endpoint's, streamed, or its own.
type RelayBody = BoxBody<Bytes, Box<dyn std::error::Error + Send + Sync>>;

/// Where the relay sends requests, and with what key. Held only in memory:
/// its `Debug` shows neither.
#[derive(Clone)]
pub struct Upstream {
    /// Scheme, host and port, without a trailing `/`.
    origin: String,
    /// The base URL's path, without a trailing `/` (empty for the root).
    base_path: String,
    key: Option<String>,
}

impl fmt::Debug for Upstream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Upstream { .. }")
    }
}

impl Upstream {
    /// The endpoint at `base_url` (`http` or `https`), with `key` added to
    /// every forwarded request when there is one. The error never quotes the
    /// URL.
    pub fn new(base_url: &str, key: Option<&str>) -> Result<Self, String> {
        let url = reqwest::Url::parse(base_url)
            .map_err(|_| "the model's base URL is not a valid URL".to_owned())?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err("the model's base URL is not an http or https URL".into());
        }
        if url.host_str().is_none() {
            return Err("the model's base URL has no host".into());
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err("the model's base URL has a query or a fragment".into());
        }
        let origin = url.origin().ascii_serialization();
        let base_path = url.path().trim_end_matches('/').to_owned();
        Ok(Self {
            origin,
            base_path,
            key: key.filter(|key| !key.is_empty()).map(str::to_owned),
        })
    }

    /// The base URL's path, without a trailing `/`: what goes after
    /// `http://127.0.0.1:<port>` in the jail's base URL.
    pub fn base_path(&self) -> &str {
        &self.base_path
    }

    /// Whether `path` (a request's path) lies under the base path, with no
    /// `.` or `..` segment that could lead out of it.
    fn allows(&self, path: &str) -> bool {
        let under = match path.strip_prefix(self.base_path.as_str()) {
            Some(rest) => rest.is_empty() || rest.starts_with('/'),
            None => false,
        };
        under
            && path.starts_with('/')
            && !path.split('/').any(|segment| {
                let segment = segment.to_ascii_lowercase().replace("%2e", ".");
                segment == "." || segment == ".."
            })
    }
}

/// What a relay did: the requests it forwarded and whether it refused one at
/// the turn limit. Only numbers: never a URL, a key or a body.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelayReport {
    /// `POST` requests forwarded to the endpoint: the model requests.
    pub forwarded: u32,
    /// A `POST` past the turn limit got 429.
    pub refused: bool,
}

/// The counts one relay keeps.
#[derive(Debug, Default)]
struct Counts {
    forwarded: AtomicU32,
    refused: AtomicBool,
}

impl Counts {
    /// Take one model request from the budget: false past `limit`.
    fn take(&self, limit: Option<u32>) -> bool {
        let taken = self
            .forwarded
            .try_update(
                Ordering::SeqCst,
                Ordering::SeqCst,
                |forwarded| match limit {
                    Some(limit) if forwarded >= limit => None,
                    _ => Some(forwarded.saturating_add(1)),
                },
            )
            .is_ok();
        if !taken {
            self.refused.store(true, Ordering::SeqCst);
        }
        taken
    }

    fn report(&self) -> RelayReport {
        RelayReport {
            forwarded: self.forwarded.load(Ordering::SeqCst),
            refused: self.refused.load(Ordering::SeqCst),
        }
    }
}

/// What every connection of one relay shares.
struct Shared {
    upstream: Upstream,
    client: reqwest::Client,
    turn_limit: Option<u32>,
    counts: Counts,
}

/// The host side of one attempt's relay: serves its Unix socket until it is
/// stopped or dropped.
pub struct Relay {
    socket: PathBuf,
    shared: Arc<Shared>,
    server: tokio::task::JoinHandle<()>,
}

impl fmt::Debug for Relay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Relay")
            .field("socket", &self.socket)
            .field("report", &self.report())
            .finish_non_exhaustive()
    }
}

impl Relay {
    /// Serve a new Unix socket at `socket` (which must not exist), forwarding
    /// to `upstream`, with at most `turn_limit` `POST`s forwarded. Must be
    /// called within a tokio runtime.
    pub fn start(
        socket: &Path,
        upstream: Upstream,
        turn_limit: Option<u32>,
    ) -> Result<Self, String> {
        // Like reqwest's own, the client has no timeout: the attempt's wall
        // time is the only limit. It ignores proxy variables, so the request
        // goes nowhere but the endpoint.
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "cannot make the relay's HTTP client".to_owned())?;
        let listener = UnixListener::bind(socket)
            .map_err(|error| format!("cannot make the relay's socket: {error}"))?;
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))
                .map_err(|error| format!("cannot make the relay's socket private: {error}"))?;
        }
        let shared = Arc::new(Shared {
            upstream,
            client,
            turn_limit,
            counts: Counts::default(),
        });
        let server = tokio::spawn(serve(listener, shared.clone()));
        Ok(Self {
            socket: socket.to_owned(),
            shared,
            server,
        })
    }

    /// The socket the jail's half connects to.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// What the relay has done so far.
    pub fn report(&self) -> RelayReport {
        self.shared.counts.report()
    }

    /// Stop serving: every open connection is closed, the socket removed.
    pub fn stop(self) -> RelayReport {
        self.report()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.server.abort();
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Accept connections until aborted; each is served on its own task, and all
/// end with this one.
async fn serve(listener: UnixListener, shared: Arc<Shared>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    // Out of descriptors, say: try again, without spinning.
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                    continue;
                };
                connections.spawn(serve_connection(stream, shared.clone()));
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

async fn serve_connection(stream: UnixStream, shared: Arc<Shared>) {
    let service = hyper::service::service_fn(move |request| {
        let shared = shared.clone();
        async move { Ok::<_, Infallible>(handle(request, &shared).await) }
    });
    let mut builder = hyper::server::conn::http1::Builder::new();
    // No timeout while the agent's client waits between requests.
    builder.header_read_timeout(None);
    let _ = builder
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

/// The relay's own answer, with a short plain-text reason.
fn answer(status: StatusCode, reason: &str) -> Response<RelayBody> {
    let mut response = Response::new(
        Full::new(Bytes::from(format!("lakeija-evals relay: {reason}\n")))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

async fn handle(request: Request<Incoming>, shared: &Shared) -> Response<RelayBody> {
    let path = request.uri().path();
    if request.method() == Method::CONNECT || !shared.upstream.allows(path) {
        return answer(
            StatusCode::FORBIDDEN,
            "only the model endpoint's paths are forwarded",
        );
    }
    if request.method() == Method::POST && !shared.counts.take(shared.turn_limit) {
        return answer(
            StatusCode::TOO_MANY_REQUESTS,
            "the attempt's turn limit is reached",
        );
    }
    let target = format!(
        "{}{}",
        shared.upstream.origin,
        request
            .uri()
            .path_and_query()
            .map_or(path, |path_and_query| path_and_query.as_str())
    );
    let (parts, body) = request.into_parts();
    let mut headers = parts.headers;
    strip_request_headers(&mut headers);
    if let Some(key) = &shared.upstream.key {
        let Ok(mut value) = HeaderValue::from_str(&format!("Bearer {key}")) else {
            return answer(
                StatusCode::BAD_GATEWAY,
                "the model's key is not a valid header",
            );
        };
        value.set_sensitive(true);
        headers.insert(header::AUTHORIZATION, value);
    }
    let sent = shared
        .client
        .request(parts.method, target)
        .headers(headers)
        .body(reqwest::Body::wrap(body))
        .send()
        .await;
    // reqwest's errors name the URL: the agent gets none of it.
    let Ok(upstream) = sent else {
        return answer(
            StatusCode::BAD_GATEWAY,
            "the model endpoint could not be reached",
        );
    };
    let status = upstream.status();
    let mut headers = upstream.headers().clone();
    strip_hop_by_hop(&mut headers);
    let body = reqwest::Body::from(upstream)
        .map_err(|error| -> Box<dyn std::error::Error + Send + Sync> { Box::new(error) })
        .boxed();
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

/// The headers that belong to one hop, never to the other side.
const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Drop the hop-by-hop headers, and those the `Connection` header names.
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        headers.remove(*name);
    }
}

/// What the agent sent that the endpoint must not get: the hop-by-hop
/// headers, its own `Host` and `Expect`, and every key it sent.
fn strip_request_headers(headers: &mut HeaderMap) {
    strip_hop_by_hop(headers);
    for name in ["host", "expect", "authorization", "x-api-key"] {
        headers.remove(name);
    }
}

/// The jail's half: listen on `listen` (the jail's loopback), copy each
/// connection to the Unix socket at `socket`, run `command` as a child with
/// this process's environment less `PWD` and its standard streams, and return its exit code
/// (128 + the signal that ended it). The child's process group is killed when
/// it ends, and the child dies with this process.
pub async fn run_jail_side(
    listen: &str,
    socket: &Path,
    command: &[OsString],
) -> Result<i32, String> {
    let Some((program, args)) = command.split_first() else {
        return Err("agent-relay needs a command to run".into());
    };
    let listener = TcpListener::bind(listen)
        .await
        .map_err(|error| format!("cannot listen on {listen}: {error}"))?;
    let socket = socket.to_owned();
    let accept = tokio::spawn(async move {
        let mut copies = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((mut tcp, _)) = accepted else {
                        tokio::time::sleep(ACCEPT_BACKOFF).await;
                        continue;
                    };
                    let socket = socket.clone();
                    copies.spawn(async move {
                        // A socket that is not there closes the connection:
                        // the agent sees the endpoint fail.
                        if let Ok(mut unix) = UnixStream::connect(&socket).await {
                            let _ = tokio::io::copy_bidirectional(&mut tcp, &mut unix).await;
                        }
                    });
                }
                Some(_) = copies.join_next(), if !copies.is_empty() => {}
            }
        }
    });

    let mut child = tokio::process::Command::new(program);
    // bwrap sets `PWD` after its `--chdir`, and no option unsets it: the
    // child gets only the variables the jail was given.
    child
        .args(args)
        .env_remove("PWD")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .process_group(0);
    // SAFETY: prctl(2) only, between fork and exec.
    unsafe {
        child.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = crate::spawn::retrying(|| child.spawn())
        .await
        .map_err(|error| format!("cannot start {}: {error}", Path::new(program).display()))?;
    let pid = child.id().and_then(|pid| i32::try_from(pid).ok());
    let status = child.wait().await;
    // What the child left running in its group goes with it.
    if let Some(pid) = pid {
        // SAFETY: kill(2) on the group the child led.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    accept.abort();
    let status = status.map_err(|error| format!("cannot wait for the child: {error}"))?;
    Ok(exit_code(status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_under_the_base_path_are_allowed() {
        let upstream = Upstream::new("https://example.invalid/api/v1/", Some("k")).unwrap();
        assert_eq!(upstream.base_path(), "/api/v1");
        for allowed in ["/api/v1", "/api/v1/", "/api/v1/chat/completions"] {
            assert!(upstream.allows(allowed), "{allowed}");
        }
        for refused in [
            "/",
            "/api",
            "/api/v1x/chat",
            "/api/v1/../v2",
            "/api/v1/%2E%2E/v2",
            "/api/v1/./chat",
            "",
        ] {
            assert!(!upstream.allows(refused), "{refused}");
        }
        let root = Upstream::new("http://example.invalid", None).unwrap();
        assert_eq!(root.base_path(), "");
        assert!(root.allows("/chat/completions"));
        assert!(!root.allows("/a/../b"));
    }

    #[test]
    fn a_bad_base_url_is_refused_without_quoting_it() {
        for bad in [
            "example.invalid/v1",
            "ftp://example.invalid/v1",
            "http://example.invalid/v1?x=1",
        ] {
            let error = Upstream::new(bad, None).unwrap_err();
            assert!(!error.contains("example.invalid"), "{error}");
        }
    }

    #[test]
    fn an_empty_key_adds_no_header() {
        assert!(
            Upstream::new("http://h/v1", Some(""))
                .unwrap()
                .key
                .is_none()
        );
    }

    #[test]
    fn the_agents_keys_and_hop_headers_are_dropped() {
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("authorization", "Bearer placeholder"),
            ("x-api-key", "placeholder"),
            ("host", "127.0.0.1:8080"),
            ("connection", "keep-alive, x-private"),
            ("x-private", "1"),
            ("transfer-encoding", "chunked"),
            ("expect", "100-continue"),
            ("content-type", "application/json"),
            ("content-length", "2"),
        ] {
            headers.insert(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
        strip_request_headers(&mut headers);
        let mut left: Vec<&str> = headers.keys().map(HeaderName::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["content-length", "content-type"]);
    }

    #[test]
    fn the_turn_limit_counts_and_refuses() {
        let counts = Counts::default();
        assert!(counts.take(Some(2)));
        assert!(counts.take(Some(2)));
        assert!(!counts.take(Some(2)));
        assert_eq!(
            counts.report(),
            RelayReport {
                forwarded: 2,
                refused: true
            }
        );
        let unlimited = Counts::default();
        for _ in 0..100 {
            assert!(unlimited.take(None));
        }
        assert!(!unlimited.report().refused);
    }
}
