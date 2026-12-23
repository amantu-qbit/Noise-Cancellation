//! # quelld
//!
//! A small network front end for the [`quell`] noise suppression engine.
//!
//! | Endpoint            | Purpose                                              |
//! |---------------------|------------------------------------------------------|
//! | `GET /v1/stream`    | WebSocket: raw audio in, cleaned audio out           |
//! | `POST /v1/denoise`  | Upload a WAV file or raw PCM, receive it cleaned     |
//! | `GET /v1/info`      | Version, limits, models and formats as JSON          |
//! | `GET /healthz`      | Liveness probe                                       |
//! | `GET /metrics`      | Prometheus metrics                                   |
//!
//! Run the `quelld` binary, or embed the server with [`serve`].

#![warn(missing_debug_implementations)]

mod batch;
pub mod client;
mod config;
mod connection;
mod error;
pub mod metrics;
mod params;
mod stream;

use std::future::Future;
use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};

use connection::Connection;

pub use config::{streams_per_thread, ServerConfig};
pub use error::ApiError;
pub use params::SampleFormat;

/// Everything the request handlers share.
#[derive(Debug)]
pub(crate) struct AppState {
    pub(crate) config: ServerConfig,
    pub(crate) metrics: metrics::Metrics,
    pub(crate) stream_slots: Arc<Semaphore>,
    pub(crate) batch_slots: Arc<Semaphore>,
    /// Flips when the server starts to shut down.
    pub(crate) shutdown: watch::Receiver<bool>,
}

/// The API key a request presents: a bearer token, an `x-api-key` header
/// or, for clients that cannot set headers on a WebSocket, an `api_key`
/// query parameter.
pub(crate) fn api_key(headers: &HeaderMap, query: Option<&str>) -> Option<String> {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some((scheme, token)) = value.split_once(' ') {
            if scheme.eq_ignore_ascii_case("bearer") {
                return Some(token.trim().to_string());
            }
        }
    }
    if let Some(value) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        return Some(value.trim().to_string());
    }
    params::Query::parse(query).take(&["api_key"])
}

fn json(body: String) -> Response {
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

async fn health() -> &'static str {
    "ok\n"
}

async fn info(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let config = &state.config;
    if !config.accepts(api_key(&headers, query.as_deref()).as_deref()) {
        state.metrics.rejected(metrics::Rejection::Unauthorized);
        return ApiError::unauthorized().into_response();
    }
    json(
        serde_json::json!({
            "name": "quell",
            "version": quell::VERSION,
            "simd": quell::simd_backend(),
            "frame_ms": 10,
            "latency_ms": 10 * config.model.latency_frames(),
            "model": config.model.name(),
            "models": quell::Model::ALL.map(|m| serde_json::json!({
                "name": m.name(),
                "latency_ms": 10 * m.latency_frames(),
            })),
            // The usual ones; any multiple of the step within the range works.
            "sample_rates": [8000, 12000, 16000, 24000, 32000, 44100, 48000, 88200, 96000],
            "sample_rate_min": quell::stft::MIN_SAMPLE_RATE,
            "sample_rate_max": quell::stft::MAX_SAMPLE_RATE,
            "sample_rate_step": quell::stft::FRAMES_PER_SECOND,
            "formats": quell::pcm::SampleFormat::ALL.map(|f| f.name()),
            "auth_required": !config.api_keys.is_empty(),
            "limits": {
                "max_streams": config.max_streams,
                "max_batch": config.max_batch,
                "max_channels": config.max_channels,
                "max_message_bytes": config.max_message_bytes,
                "max_body_bytes": config.max_body_bytes,
                "idle_timeout_seconds": config.idle_timeout.as_secs_f64(),
            },
        })
        .to_string(),
    )
}

async fn metrics_page(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    if !state
        .config
        .accepts(api_key(&headers, query.as_deref()).as_deref())
    {
        state.metrics.rejected(metrics::Rejection::Unauthorized);
        return ApiError::unauthorized().into_response();
    }
    let mut response = state.metrics.render().into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    response
}

async fn not_found() -> Response {
    ApiError {
        status: StatusCode::NOT_FOUND,
        code: "not_found",
        message: "no such endpoint; see /v1/info".into(),
    }
    .into_response()
}

async fn wrong_method() -> Response {
    ApiError {
        status: StatusCode::METHOD_NOT_ALLOWED,
        code: "method_not_allowed",
        message: "this endpoint does not take that method; see /v1/info".into(),
    }
    .into_response()
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(info))
        .route("/healthz", get(health))
        .route("/metrics", get(metrics_page))
        .route("/v1/info", get(info))
        .route("/v1/stream", get(stream::handle))
        .route("/v1/denoise", post(batch::handle))
        .fallback(not_found)
        .method_not_allowed_fallback(wrong_method)
        .with_state(state)
}

/// Most permits any of the limits may have, so that all of them can be
/// collected again at shutdown.
const MAX_PERMITS: usize = 1 << 24;

/// Whether a failed `accept` concerns only the connection that was lost.
fn is_connection_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    )
}

/// Serve on `listener` until `shutdown` resolves. Streams are then closed
/// with a "going away" status, requests in flight are completed, and the
/// future returns.
pub async fn serve(
    listener: TcpListener,
    mut config: ServerConfig,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    config.max_connections = config.max_connections.clamp(1, MAX_PERMITS);
    config.max_streams = config.max_streams.min(MAX_PERMITS);
    config.max_batch = config.max_batch.min(MAX_PERMITS);
    let (stop_tx, stop_rx) = watch::channel(false);
    let connection_slots = Arc::new(Semaphore::new(config.max_connections));
    let state = Arc::new(AppState {
        stream_slots: Arc::new(Semaphore::new(config.max_streams)),
        batch_slots: Arc::new(Semaphore::new(config.max_batch)),
        metrics: metrics::Metrics::default(),
        shutdown: stop_rx.clone(),
        config,
    });
    let app = router(state.clone());
    // A client gets a limited time to send a request, which also closes
    // connections that are opened and then left unused.
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(state.config.header_timeout);

    let mut shutdown = pin!(shutdown);
    loop {
        // Room is found before a connection is taken, so that the excess
        // waits in the backlog of the socket and not in this process.
        let permit = tokio::select! {
            permit = connection_slots.clone().acquire_owned() => {
                permit.expect("the semaphore is never closed")
            }
            _ = &mut shutdown => break,
        };
        let stream = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(error) if is_connection_error(&error) => continue,
                Err(_) => {
                    // Out of file descriptors or memory: let connections
                    // finish before trying again.
                    state.metrics.accept_failed();
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(1)) => continue,
                        _ = &mut shutdown => break,
                    }
                }
            },
            _ = &mut shutdown => break,
        };
        // Audio arrives in small messages that must not wait for one another.
        let _ = stream.set_nodelay(true);
        let service = TowerToHyperService::new(app.clone());
        let connection = http
            .serve_connection(
                TokioIo::new(Connection::new(stream, state.config.idle_timeout)),
                service,
            )
            .with_upgrades();
        let mut stop = stop_rx.clone();
        tokio::spawn(async move {
            let mut connection = pin!(connection);
            tokio::select! {
                _ = connection.as_mut() => {}
                _ = stop.changed() => {
                    // Answer the request in flight, then close.
                    connection.as_mut().graceful_shutdown();
                    let _ = connection.await;
                }
            }
            drop(permit);
        });
    }
    drop(listener);
    let _ = stop_tx.send(true);

    // Wait for the connections to finish, then for the streams and uploads
    // that outlive the connections they came in on.
    let config = &state.config;
    let _ = connection_slots
        .acquire_many(config.max_connections as u32)
        .await;
    let _ = state
        .stream_slots
        .acquire_many(config.max_streams as u32)
        .await;
    let _ = state
        .batch_slots
        .acquire_many(config.max_batch as u32)
        .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_key_is_found_wherever_it_is_given() {
        let mut headers = HeaderMap::new();
        assert_eq!(api_key(&headers, None), None);
        assert_eq!(
            api_key(&headers, Some("sample_rate=8000&api_key=q%2Fkey")).as_deref(),
            Some("q/key")
        );
        headers.insert("x-api-key", HeaderValue::from_static("header-key"));
        assert_eq!(
            api_key(&headers, Some("api_key=q")).as_deref(),
            Some("header-key")
        );
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer token-1"),
        );
        assert_eq!(api_key(&headers, None).as_deref(), Some("token-1"));
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic abc"));
        assert_eq!(api_key(&headers, None).as_deref(), Some("header-key"));
    }
}
