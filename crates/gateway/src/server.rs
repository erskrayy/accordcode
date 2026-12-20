use std::{
    convert::Infallible,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use accordcode_connections::{ConnectionLease, FileConnectionStore};
use accordcode_domain::{
    AccordError, Cancellation, ConnectionId, ErrorKind, Result, SecretStore, SecretValue,
};
use http_body_util::{BodyExt, Full, Limited, combinators::UnsyncBoxBody};
use hyper::{
    Request, Response, StatusCode,
    body::{Body, Bytes, Frame, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use reqwest::{Client, header::HeaderValue};
use serde_json::json;
use tokio::{
    net::TcpListener,
    sync::mpsc,
    task::{JoinHandle, JoinSet},
};

use crate::sse::SseDecoder;
use crate::{
    routing,
    transport::{controlled, failure, until_cancelled},
};

type ResponseBody = UnsyncBoxBody<Bytes, io::Error>;
const MAX_REQUEST: usize = 32 * 1024 * 1024;

pub(crate) struct State<S: SecretStore> {
    connections: Arc<FileConnectionStore<S>>,
    connection_id: ConnectionId,
    token: Arc<SecretValue>,
    authority: String,
    timeout: Duration,
    client: Client,
}

impl<S: SecretStore> State<S> {
    pub fn new(
        connections: Arc<FileConnectionStore<S>>,
        connection_id: ConnectionId,
        token: Arc<SecretValue>,
        address: SocketAddr,
        timeout: Duration,
    ) -> Result<Self> {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| failure("Cannot initialize native gateway HTTP client"))?;
        Ok(Self {
            connections,
            connection_id,
            token,
            authority: address.to_string(),
            timeout,
            client,
        })
    }
}

struct CancelOnDrop(Cancellation);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct ForwardBody<S: SecretStore> {
    receiver: mpsc::Receiver<io::Result<Bytes>>,
    worker: JoinHandle<()>,
    _lease: ConnectionLease<S>,
    completed: Arc<AtomicBool>,
    reported_error: bool,
}

impl<S: SecretStore> Body for ForwardBody<S> {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        match self.receiver.poll_recv(context) {
            Poll::Ready(Some(chunk)) => {
                self.reported_error |= chunk.is_err();
                Poll::Ready(Some(chunk.map(Frame::data)))
            }
            Poll::Ready(None)
                if !self.completed.load(Ordering::Acquire) && !self.reported_error =>
            {
                self.reported_error = true;
                Poll::Ready(Some(Err(io::Error::other(
                    "Native gateway response did not complete",
                ))))
            }
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S: SecretStore> Drop for ForwardBody<S> {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

fn error_response(status: StatusCode, kind: &str, message: &str) -> Response<ResponseBody> {
    let bytes = Bytes::from(
        json!({"type": "error", "error": {"type": kind, "message": message}}).to_string(),
    );
    let mut response = Response::new(
        Full::new(bytes)
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert("content-type", HeaderValue::from_static("application/json"));
    response
}

fn from_error(error: AccordError) -> Response<ResponseBody> {
    let (status, kind) = match error.kind {
        ErrorKind::InvalidInput => (StatusCode::BAD_REQUEST, "invalid_request_error"),
        ErrorKind::NotFound => (StatusCode::NOT_FOUND, "not_found_error"),
        ErrorKind::Unsupported => (StatusCode::NOT_IMPLEMENTED, "unsupported_error"),
        ErrorKind::Storage => (StatusCode::SERVICE_UNAVAILABLE, "api_error"),
        _ => (StatusCode::BAD_GATEWAY, "api_error"),
    };
    error_response(status, kind, &error.message)
}

fn authenticate<S: SecretStore>(request: &Request<Incoming>, state: &State<S>) -> bool {
    let headers = request.headers();
    if headers.get_all("host").iter().count() != 1
        || headers
            .get("host")
            .is_none_or(|value| value.as_bytes() != state.authority.as_bytes())
        || headers.contains_key("origin")
    {
        return false;
    }
    let mut credentials = headers
        .get_all("x-api-key")
        .iter()
        .map(|value| value.as_bytes())
        .chain(
            headers
                .get_all("authorization")
                .iter()
                .map(|value| value.as_bytes().strip_prefix(b"Bearer ").unwrap_or(b"")),
        );
    let Some(candidate) = credentials.next() else {
        return false;
    };
    if credentials.next().is_some() || candidate.len() != state.token.expose().len() {
        return false;
    }
    candidate
        .iter()
        .zip(state.token.expose())
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

async fn forward<S: SecretStore + 'static>(
    request: Request<Incoming>,
    state: Arc<State<S>>,
    cancellation: Cancellation,
    deadline: tokio::time::Instant,
) -> Result<Response<ResponseBody>> {
    let route = routing::route(request.method(), request.uri())?;
    let (parts, body) = request.into_parts();
    let bytes = Limited::new(body, MAX_REQUEST)
        .collect()
        .await
        .map_err(|_| AccordError::invalid("Native request body is incomplete or exceeds 32 MiB"))?
        .to_bytes();
    if parts
        .headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_none_or(|value| value.split(';').next() != Some("application/json"))
        || parts
            .headers
            .get("content-encoding")
            .is_some_and(|value| value != "identity")
    {
        return Err(AccordError::invalid("Expected uncompressed native JSON"));
    }
    let store = state.connections.clone();
    let connection_id = state.connection_id.clone();
    let acquisition_cancellation = cancellation.clone();
    let acquisition = tokio::task::spawn_blocking(move || {
        acquisition_cancellation.check()?;
        if tokio::time::Instant::now() >= deadline {
            return Err(failure("Gateway request timed out"));
        }
        let lease = store.acquire(&connection_id)?;
        acquisition_cancellation.check()?;
        if tokio::time::Instant::now() >= deadline {
            return Err(failure("Gateway request timed out"));
        }
        Ok(lease)
    });
    let lease = acquisition
        .await
        .map_err(|_| failure("Secure secret acquisition failed"))??;
    let streaming = routing::native_request(lease.profile(), &bytes)? && route == "messages";
    let url = routing::endpoint(lease.profile(), route, parts.uri.query())?;
    let mut key = HeaderValue::from_bytes(lease.secret().expose())
        .map_err(|_| AccordError::invalid("Invalid API credential"))?;
    key.set_sensitive(true);
    crate::headers::record_request(lease.profile(), lease.secret().expose());
    let mut upstream_headers = routing::native_headers(&parts.headers, false);
    for (name, value) in crate::headers::effective_headers(lease.profile()) {
        if let (Ok(name), Ok(value)) = (
            hyper::header::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            upstream_headers.insert(name, value);
        }
    }
    let mut upstream = state
        .client
        .post(url)
        .headers(upstream_headers)
        .header("x-api-key", key)
        .body(bytes)
        .send()
        .await
        .map_err(|_| failure("Native upstream request failed; automatic replay disabled"))?;
    if upstream.status().is_redirection() {
        return Err(failure("Upstream redirect refused"));
    }
    if !upstream.status().is_success() {
        return Ok(error_response(
            upstream.status(),
            "api_error",
            "Upstream rejected the native request; response details withheld",
        ));
    }
    if streaming
        && upstream
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_none_or(|value| value.split(';').next() != Some("text/event-stream"))
    {
        return Err(failure("Expected native Messages SSE"));
    }
    let headers = routing::native_headers(upstream.headers(), true);
    let status = upstream.status();
    let (sender, receiver) = mpsc::channel(2);
    let completed = Arc::new(AtomicBool::new(false));
    let upstream_completed = completed.clone();
    let worker = tokio::spawn(async move {
        let mut sse = SseDecoder::default();
        let mut terminal = false;
        loop {
            let next = tokio::select! {
                biased;
                _ = sender.closed() => break,
                next = controlled(async { upstream.chunk().await.map_err(|_| failure("Native upstream stream interrupted")) }, &cancellation, deadline) => next,
            };
            let mut malformed = false;
            let chunk = match next {
                Ok(Some(chunk)) => {
                    if streaming {
                        let valid = sse.push(&chunk).into_iter().try_for_each(|frame| {
                            let frame = frame?;
                            let value: serde_json::Value = serde_json::from_str(&frame.data)
                                .map_err(|_| failure("Malformed native SSE"))?;
                            let kind = value["type"]
                                .as_str()
                                .ok_or_else(|| failure("Malformed native SSE"))?;
                            if terminal || (!frame.event.is_empty() && frame.event != kind) {
                                return Err(failure("Malformed native SSE"));
                            }
                            terminal = kind == "message_stop" || kind == "error";
                            Ok(())
                        });
                        malformed = valid.is_err();
                    }
                    Ok(chunk)
                }
                Ok(None) => {
                    if !streaming || (terminal && sse.eof().is_ok()) {
                        upstream_completed.store(true, Ordering::Release);
                    }
                    break;
                }
                Err(_) => Err(io::Error::other(
                    "Native gateway stream interrupted or timed out",
                )),
            };
            let failed = chunk.is_err();
            tokio::select! {
                biased;
                _ = until_cancelled(&cancellation) => break,
                _ = tokio::time::sleep_until(deadline) => break,
                result = sender.send(chunk) => if result.is_err() { break; },
            }
            if failed || malformed {
                break;
            }
        }
    });
    let mut response = Response::new(
        ForwardBody {
            receiver,
            worker,
            _lease: lease,
            completed,
            reported_error: false,
        }
        .boxed_unsync(),
    );
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}

async fn handle<S: SecretStore + 'static>(
    request: Request<Incoming>,
    state: Arc<State<S>>,
    cancellation: Cancellation,
) -> std::result::Result<Response<ResponseBody>, Infallible> {
    if !authenticate(&request, &state) {
        return Ok(error_response(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "Invalid gateway process credential or authority",
        ));
    }
    let deadline = tokio::time::Instant::now() + state.timeout;
    let response = controlled(
        forward(request, state, cancellation.clone(), deadline),
        &cancellation,
        deadline,
    )
    .await;
    Ok(response.unwrap_or_else(from_error))
}

pub(crate) async fn serve<S: SecretStore + 'static>(
    listener: TcpListener,
    state: Arc<State<S>>,
    cancellation: Cancellation,
) -> Result<()> {
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = until_cancelled(&cancellation) => break,
            _ = tasks.join_next(), if !tasks.is_empty() => {},
            accepted = listener.accept(), if tasks.len() < 32 => {
                let (socket, _) = accepted.map_err(|_| failure("Loopback gateway accept failed"))?;
                let state = state.clone();
                tasks.spawn(async move {
                    let cancelled = Cancellation::default();
                    let _guard = CancelOnDrop(cancelled.clone());
                    let service = service_fn(move |request| handle(request, state.clone(), cancelled.clone()));
                    let _ = http1::Builder::new().keep_alive(false).half_close(false).max_headers(128).max_buf_size(64 * 1024)
                        .timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(10))
                        .serve_connection(TokioIo::new(socket), service).await;
                });
            },
        }
    }
    tasks.shutdown().await;
    Ok(())
}
