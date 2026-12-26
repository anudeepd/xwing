//! HTTP/1.1 accept loop with per-connection sendfile slots.
//!
//! HTTP/1.1 is deliberate: the sendfile transport replaces plain-text body
//! bytes, so a negotiated HTTP/2 connection would corrupt framing. TLS and
//! HTTP/2 belong at the reverse proxy; the backend link stays HTTP/1.1.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tower::ServiceExt;
use tracing::{debug, warn};

use crate::metrics::{ConnectionGuard, Metrics};
use crate::sendfile::{SendfileSlot, SendfileStream};

pub(crate) const MAX_CONNECTIONS: usize = 16_384;
const GRACEFUL_DRAIN: Duration = Duration::from_secs(60);

pub async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: watch::Receiver<bool>,
    metrics: Arc<Metrics>,
) {
    serve_with(listener, router, shutdown, GRACEFUL_DRAIN, 0, metrics).await;
}

/// Accept loop with explicit tuning knobs for deterministic socket tests.
///
/// Production code always passes [`GRACEFUL_DRAIN`] and zero injected accept
/// failures; tests use the other values to cover OS failure paths without
/// exhausting file descriptors.
#[doc(hidden)]
pub async fn serve_with(
    listener: TcpListener,
    router: Router,
    mut shutdown: watch::Receiver<bool>,
    graceful_drain: Duration,
    mut accept_failures: usize,
    metrics: Arc<Metrics>,
) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks: JoinSet<()> = JoinSet::new();
    loop {
        tokio::select! {
            _ = wait_for_shutdown(&mut shutdown) => break,
            Some(_) = tasks.join_next(), if !tasks.is_empty() => continue,
            accepted = accept_one(&listener, &mut accept_failures) => {
                let (stream, peer) = match accepted {
                    Ok(accepted) => accepted,
                    Err(err) => {
                        warn!(error = %err, "accept failed");
                        continue;
                    }
                };
                let _ = stream.set_nodelay(true);
                let permit = slots
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("connection semaphore is never closed");
                let slot = Arc::new(SendfileSlot::new());
                let router = router.clone();
                let mut connection_shutdown = shutdown.clone();
                let connection_guard = ConnectionGuard::new(metrics.clone());
                tasks.spawn(async move {
                    let _permit = permit;
                    let _connection_guard = connection_guard;
                    serve_connection(
                        stream,
                        peer,
                        router,
                        slot,
                        &mut connection_shutdown,
                        graceful_drain,
                    )
                    .await;
                });
            }
        }
    }

    let _ = tokio::time::timeout(graceful_drain, async {
        while tasks.join_next().await.is_some() {}
    })
    .await;
    tasks.abort_all();
}

async fn accept_one(
    listener: &TcpListener,
    accept_failures: &mut usize,
) -> std::io::Result<(tokio::net::TcpStream, SocketAddr)> {
    if *accept_failures > 0 {
        *accept_failures -= 1;
        return Err(std::io::Error::other("injected accept failure"));
    }
    listener.accept().await
}

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }
    let _ = shutdown.changed().await;
}

async fn serve_connection(
    stream: tokio::net::TcpStream,
    peer: SocketAddr,
    router: Router,
    slot: Arc<SendfileSlot>,
    shutdown: &mut watch::Receiver<bool>,
    graceful_drain: Duration,
) {
    let io = TokioIo::new(SendfileStream::new(stream, slot.clone()));
    let service = service_fn(move |request: Request<Incoming>| {
        let router = router.clone();
        let slot = slot.clone();
        async move {
            let mut request = request.map(axum::body::Body::new);
            request.extensions_mut().insert(slot);
            request.extensions_mut().insert(ConnectInfo(peer));
            router.oneshot(request).await
        }
    });
    let connection = http1::Builder::new()
        .keep_alive(true)
        .serve_connection(io, service);
    tokio::pin!(connection);
    tokio::select! {
        result = &mut connection => {
            if let Err(err) = result {
                debug!(peer = %peer, error = %err, "connection closed with error");
            }
        }
        _ = shutdown.changed() => {
            connection.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(graceful_drain, connection.as_mut()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn router() -> Router {
        Router::new().route("/", axum::routing::get(|| async { "ok" }))
    }

    async fn listener() -> TcpListener {
        TcpListener::bind("127.0.0.1:0").await.unwrap()
    }

    fn metrics() -> Arc<Metrics> {
        Arc::new(Metrics::default())
    }

    async fn request(addr: SocketAddr, payload: &[u8]) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(payload).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        String::from_utf8_lossy(&response).into_owned()
    }

    #[tokio::test]
    async fn serves_a_request_and_drains_the_connection() {
        let listener = listener().await;
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = watch::channel(false);
        let server = tokio::spawn(serve_with(
            listener,
            router(),
            rx,
            Duration::from_secs(1),
            0,
            metrics(),
        ));
        let response = request(
            addr,
            b"GET / HTTP/1.1\r\nHost: example\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn shutdown_already_requested_skips_accepting() {
        let listener = listener().await;
        let (_tx, rx) = watch::channel(true);
        tokio::time::timeout(
            Duration::from_secs(3),
            serve_with(
                listener,
                router(),
                rx,
                Duration::from_millis(1),
                0,
                metrics(),
            ),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn injected_accept_failure_is_retried() {
        let listener = listener().await;
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = watch::channel(false);
        let server = tokio::spawn(serve_with(
            listener,
            router(),
            rx,
            Duration::from_secs(1),
            1,
            metrics(),
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let response = request(
            addr,
            b"GET / HTTP/1.1\r\nHost: example\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200"));
        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn idle_connection_is_gracefully_shut_down() {
        let listener = listener().await;
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = watch::channel(false);
        let server = tokio::spawn(serve_with(
            listener,
            router(),
            rx,
            Duration::from_millis(1),
            0,
            metrics(),
        ));
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: example\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
        let mut buffer = Vec::new();
        let _ = client.read_to_end(&mut buffer).await;
    }

    #[tokio::test]
    async fn malformed_request_is_logged() {
        let listener = listener().await;
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = watch::channel(false);
        let server = tokio::spawn(serve_with(
            listener,
            router(),
            rx,
            Duration::from_secs(1),
            0,
            metrics(),
        ));
        let response = request(addr, b"not http at all\r\n\r\n").await;
        assert!(!response.contains("200"));
        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn serve_wrapper_returns_when_shutdown_is_ready() {
        let listener = listener().await;
        let (_tx, rx) = watch::channel(true);
        tokio::time::timeout(
            Duration::from_secs(3),
            serve(listener, router(), rx, metrics()),
        )
        .await
        .unwrap();
    }
}
