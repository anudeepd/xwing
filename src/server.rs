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

use crate::sendfile::{SendfileSlot, SendfileStream};

const MAX_CONNECTIONS: usize = 16_384;
const GRACEFUL_DRAIN: Duration = Duration::from_secs(60);

pub async fn serve(
    listener: TcpListener,
    router: Router,
    mut shutdown: watch::Receiver<bool>,
) -> std::io::Result<()> {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks: JoinSet<()> = JoinSet::new();
    loop {
        tokio::select! {
            _ = wait_for_shutdown(&mut shutdown) => break,
            Some(_) = tasks.join_next(), if !tasks.is_empty() => continue,
            accepted = listener.accept() => {
                let (stream, peer) = match accepted {
                    Ok(accepted) => accepted,
                    Err(err) => {
                        warn!(error = %err, "accept failed");
                        continue;
                    }
                };
                let _ = stream.set_nodelay(true);
                let permit = match slots.clone().acquire_owned().await {
                    Ok(permit) => permit,
                    Err(_) => break,
                };
                let slot = Arc::new(SendfileSlot::new());
                let router = router.clone();
                let mut connection_shutdown = shutdown.clone();
                tasks.spawn(async move {
                    let _permit = permit;
                    serve_connection(stream, peer, router, slot, &mut connection_shutdown).await;
                });
            }
        }
    }

    let deadline = tokio::time::sleep(GRACEFUL_DRAIN);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            joined = tasks.join_next() => {
                if joined.is_none() {
                    break;
                }
            }
        }
    }
    tasks.abort_all();
    Ok(())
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
) {
    let io = TokioIo::new(SendfileStream::new(stream, slot.clone()));
    let service = service_fn(move |request: Request<Incoming>| {
        let router = router.clone();
        let slot = slot.clone();
        async move {
            let mut request = request.map(axum::body::Body::new);
            request.extensions_mut().insert(slot);
            request.extensions_mut().insert(ConnectInfo(peer));
            router
                .oneshot(request)
                .await
                .map_err(|_| std::io::Error::other("router failed"))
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
            let _ = tokio::time::timeout(GRACEFUL_DRAIN, connection.as_mut()).await;
        }
    }
}
