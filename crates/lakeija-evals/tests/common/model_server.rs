//! A fake model server: a tokio HTTP/1.1 server on `127.0.0.1:0` that
//! records each request and answers with canned chunks, each after its own
//! delay, so a test can see whether an answer streams.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::Frame;
use hyper_util::rt::TokioIo;

/// A request as the server got it.
#[derive(Debug, Clone)]
pub struct Got {
    pub method: String,
    /// The path and query.
    pub path: String,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Got {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// An answer: status, content type, and chunks each sent after its delay.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub content_type: &'static str,
    pub chunks: Vec<(Duration, String)>,
}

impl Answer {
    pub fn json(body: &str) -> Self {
        Self {
            status: 200,
            content_type: "application/json",
            chunks: vec![(Duration::ZERO, body.to_owned())],
        }
    }

    /// Server-sent events: each event after its delay.
    pub fn sse(events: &[(Duration, &str)]) -> Self {
        Self {
            status: 200,
            content_type: "text/event-stream",
            chunks: events
                .iter()
                .map(|(delay, data)| (*delay, format!("data: {data}\n\n")))
                .collect(),
        }
    }
}

type Answerer = dyn Fn(&Got) -> Answer + Send + Sync;

#[derive(Default)]
struct State {
    got: Mutex<Vec<Got>>,
    /// (request index, chunk index, when it was handed to the connection)
    sent: Mutex<Vec<(usize, usize, SystemTime)>>,
    in_flight: AtomicUsize,
    most_in_flight: AtomicUsize,
}

pub struct ModelServer {
    pub addr: SocketAddr,
    state: Arc<State>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ModelServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ModelServer {
    /// Serve on a free port of `127.0.0.1`, answering with `answer`.
    pub async fn start(answer: impl Fn(&Got) -> Answer + Send + Sync + 'static) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(State::default());
        let answer: Arc<Answerer> = Arc::new(answer);
        let shared = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let state = shared.clone();
                let answer = answer.clone();
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |request| {
                        let state = state.clone();
                        let answer = answer.clone();
                        async move { Ok::<_, Infallible>(serve(request, &state, &*answer).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Self { addr, state, task }
    }

    /// The server's base URL, with the path `/v1`.
    pub fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    /// The requests so far.
    pub fn got(&self) -> Vec<Got> {
        self.state.got.lock().unwrap().clone()
    }

    /// When each chunk of request `request` went out.
    pub fn sent(&self, request: usize) -> Vec<SystemTime> {
        let mut sent: Vec<_> = self
            .state
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(r, ..)| *r == request)
            .map(|(_, chunk, when)| (*chunk, *when))
            .collect();
        sent.sort();
        sent.into_iter().map(|(_, when)| when).collect()
    }

    /// The most requests that were being answered at once.
    pub fn most_in_flight(&self) -> usize {
        self.state.most_in_flight.load(Ordering::SeqCst)
    }
}

async fn serve(
    request: hyper::Request<hyper::body::Incoming>,
    state: &Arc<State>,
    answer: &Answerer,
) -> hyper::Response<Chunks> {
    let in_flight = state.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    state.most_in_flight.fetch_max(in_flight, Ordering::SeqCst);
    let (parts, body) = request.into_parts();
    let body = body
        .collect()
        .await
        .map(|b| b.to_bytes())
        .unwrap_or_default();
    let got = Got {
        method: parts.method.to_string(),
        path: parts
            .uri
            .path_and_query()
            .map_or_else(String::new, |p| p.as_str().to_owned()),
        headers: parts
            .headers
            .iter()
            .map(|(n, v)| (n.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
            .collect(),
        body: String::from_utf8_lossy(&body).into_owned(),
    };
    let answer = answer(&got);
    let index = {
        let mut all = state.got.lock().unwrap();
        all.push(got);
        all.len() - 1
    };
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let state = state.clone();
    let chunks = answer.chunks;
    let first_delay = chunks.first().map_or(Duration::ZERO, |(delay, _)| *delay);
    // The headers wait for the first chunk, so a delayed first chunk is a
    // delayed first byte.
    tokio::time::sleep(first_delay).await;
    tokio::spawn(async move {
        for (n, (delay, text)) in chunks.into_iter().enumerate() {
            if n > 0 {
                tokio::time::sleep(delay).await;
            }
            state
                .sent
                .lock()
                .unwrap()
                .push((index, n, SystemTime::now()));
            if tx.send(Bytes::from(text)).await.is_err() {
                break;
            }
        }
        state.in_flight.fetch_sub(1, Ordering::SeqCst);
    });
    hyper::Response::builder()
        .status(answer.status)
        .header("content-type", answer.content_type)
        .body(Chunks(rx))
        .unwrap()
}

/// A body fed from a channel, a frame per chunk.
pub struct Chunks(tokio::sync::mpsc::Receiver<Bytes>);

impl hyper::body::Body for Chunks {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0
            .poll_recv(cx)
            .map(|chunk| chunk.map(|b| Ok(Frame::data(b))))
    }
}
