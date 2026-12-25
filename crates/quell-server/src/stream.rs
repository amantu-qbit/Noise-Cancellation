//! `GET /v1/stream`: real-time suppression over a WebSocket.
//!
//! The client sends binary messages of raw interleaved PCM and receives
//! binary messages of the same layout, delayed by 20 ms, or by 10 ms with the
//! statistical model. A message of whole 10 ms frames is answered by one
//! message of the same size, or of a smaller one if one of the channels is
//! that of a loudspeaker, which does not come back. Text messages carry
//! JSON: the server announces `ready`, may send `vad`, `echo` and `error`
//! events, and understands `configure`, `reset` and `finish`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use quell::Alignment;
use serde_json::{json, Value};
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::timeout;

use crate::error::ApiError;
use crate::metrics::{Endpoint, Rejection};
use crate::params::{check_attenuation, Deframer, StreamParams};
use crate::AppState;

/// Per-connection read buffer. Real-time messages are a few hundred bytes
/// to a few kilobytes, so a small buffer keeps thousands of idle streams
/// cheap; larger messages still work, with more reads.
const READ_BUFFER_BYTES: usize = 4096;
/// Audio is fed to the suppressor in pieces of at most this many sample
/// frames, yielding to other tasks in between when a message is large.
const SLICE_FRAMES: usize = 4800;
/// Seconds of audio before a client is told again that the echo comes too
/// early.
const ECHO_EVENT_SECONDS: u64 = 5;
/// How long to wait for the other side to complete a closing handshake.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

/// Close codes used by the server.
mod close {
    pub const NORMAL: u16 = 1000;
    pub const GOING_AWAY: u16 = 1001;
    pub const PROTOCOL_ERROR: u16 = 1002;
    pub const TOO_BIG: u16 = 1009;
    pub const INTERNAL_ERROR: u16 = 1011;
}

pub(crate) async fn handle(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if !state
        .config
        .accepts(crate::api_key(&headers, query.as_deref()).as_deref())
    {
        state.metrics.rejected(Rejection::Unauthorized);
        return ApiError::unauthorized().into_response();
    }
    let params = match StreamParams::parse(query.as_deref(), &state.config) {
        Ok(params) => params,
        Err(error) => {
            state.metrics.rejected(Rejection::BadRequest);
            return error.into_response();
        }
    };
    let Ok(upgrade) = upgrade else {
        state.metrics.rejected(Rejection::BadRequest);
        return ApiError {
            status: axum::http::StatusCode::UPGRADE_REQUIRED,
            code: "upgrade_required",
            message: "this endpoint speaks WebSocket; connect with a ws:// or wss:// URL".into(),
        }
        .into_response();
    };
    let slots = params.slots(state.config.max_streams);
    let Ok(permit) = state.stream_slots.clone().try_acquire_many_owned(slots) else {
        state.metrics.rejected(Rejection::AtCapacity);
        return ApiError::at_capacity("streams").into_response();
    };

    let limit = state.config.max_message_bytes;
    upgrade
        .max_message_size(limit)
        .max_frame_size(limit)
        .read_buffer_size(READ_BUFFER_BYTES)
        // Write each reply at once: there is nothing to batch it with.
        .write_buffer_size(0)
        // What a client that does not read may leave waiting here: without a
        // limit, the answers to a flood of pings would pile up for ever.
        .max_write_buffer_size(limit.saturating_mul(2).max(64 << 10))
        .on_upgrade(move |socket| serve(socket, state, params, permit))
}

/// Send a close frame, then wait briefly for the peer to finish the closing
/// handshake so that it sees a clean close rather than a reset.
async fn close(socket: &mut WebSocket, code: u16, reason: &str) {
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    // A peer that reads nothing must not hold the stream open.
    let sent = timeout(CLOSE_WAIT, socket.send(Message::Close(Some(frame)))).await;
    if matches!(sent, Ok(Ok(()))) {
        linger(socket).await;
    }
}

/// Read and discard until the connection is closed.
async fn linger(socket: &mut WebSocket) {
    let _ = timeout(CLOSE_WAIT, async {
        while let Some(Ok(_)) = socket.recv().await {}
    })
    .await;
}

/// Whether a receive error means the peer sent more than the size limit.
fn is_size_error(error: &axum::Error) -> bool {
    let text = error.to_string();
    text.contains("too long") || text.contains("limit exceeded")
}

async fn serve(
    mut socket: WebSocket,
    state: Arc<AppState>,
    params: StreamParams,
    _permit: OwnedSemaphorePermit,
) {
    let _active = state.metrics.begin(Endpoint::Stream);
    let layout = params.layout;
    let made = params
        .engine
        .denoiser(layout.sample_rate, layout.channels, Alignment::Streaming);
    let mut denoiser = match made {
        Ok(denoiser) => denoiser,
        Err(error) => {
            // The parameters were checked before the upgrade, so this is not
            // expected; report it rather than drop the connection.
            state.metrics.failed();
            close(&mut socket, close::INTERNAL_ERROR, &error.to_string()).await;
            return;
        }
    };
    let channels_out = denoiser.channels();
    let frame_samples = layout.sample_rate as usize / 100;
    let idle = state.config.idle_timeout;
    let mut shutdown = state.shutdown.clone();

    let ready = json!({
        "type": "ready",
        "version": quell::VERSION,
        "sample_rate": layout.sample_rate,
        "channels": layout.channels,
        "output_channels": channels_out,
        "format": layout.format.name(),
        "frame_samples": frame_samples,
        "model": params.engine.model.name(),
        "latency_ms": 10 * params.engine.model.latency_frames(),
        "attenuation_db": params.engine.attenuation_db,
        "voice": params.engine.voice,
        "only_near": params.engine.only_near,
    });
    if !send(&mut socket, Message::Text(ready.to_string().into()), idle).await {
        return;
    }

    // Messages need not end on sample-frame boundaries.
    let mut deframer = Deframer::new(layout);
    let mut samples: Vec<f32> = Vec::new();
    let mut cleaned: Vec<f32> = Vec::new();
    let mut frames_in: u64 = 0;
    let mut frames_out: u64 = 0;
    // Speech-probability events.
    let mut vad_peak = 0.0f32;
    let mut vad_frames_seen: u64 = 0;
    let mut vad_due = params.vad_frames as u64;
    // When the client may next be told that the echo comes too early.
    let mut echo_due: u64 = 0;

    loop {
        let received = tokio::select! {
            biased;
            _ = shutdown.changed() => {
                close(&mut socket, close::GOING_AWAY, "server is shutting down").await;
                return;
            }
            received = timeout(idle, socket.recv()) => received,
        };
        let message = match received {
            Err(_) => {
                state.metrics.failed();
                close(&mut socket, close::GOING_AWAY, "idle timeout").await;
                return;
            }
            // The connection is gone.
            Ok(None) => return,
            Ok(Some(Err(error))) => {
                state.metrics.failed();
                if is_size_error(&error) {
                    close(
                        &mut socket,
                        close::TOO_BIG,
                        "message exceeds the size limit",
                    )
                    .await;
                } else {
                    close(&mut socket, close::PROTOCOL_ERROR, "protocol error").await;
                }
                return;
            }
            Ok(Some(Ok(message))) => message,
        };

        match message {
            Message::Binary(data) => {
                samples.clear();
                deframer.push(&data, &mut samples);

                // Suppress. With events on, go frame by frame so that no
                // frame's speech probability is missed.
                cleaned.clear();
                let step = if params.vad_frames > 0 {
                    frame_samples
                } else {
                    SLICE_FRAMES
                } * layout.channels;
                let mut busy = Duration::ZERO;
                let mut clock = Instant::now();
                let mut slices = samples.chunks(step).peekable();
                let mut since_yield = 0;
                // Events that fell due in this message: frame count and peak.
                let mut events: Vec<(u64, f32)> = Vec::new();
                let mut echo_ahead = 0;
                while let Some(slice) = slices.next() {
                    let before = cleaned.len();
                    denoiser.process(slice, &mut cleaned);
                    echo_ahead = echo_ahead.max(denoiser.echo_ahead());
                    if params.vad_frames > 0 && cleaned.len() > before {
                        vad_peak = vad_peak.max(denoiser.speech_probability());
                        vad_frames_seen +=
                            ((cleaned.len() - before) / (frame_samples * channels_out)) as u64;
                        while vad_frames_seen >= vad_due {
                            events.push((vad_due, vad_peak));
                            vad_peak = 0.0;
                            vad_due += params.vad_frames as u64;
                        }
                    }
                    since_yield += slice.len();
                    if since_yield >= SLICE_FRAMES * layout.channels && slices.peek().is_some() {
                        // A long message: let other streams have a turn.
                        busy += clock.elapsed();
                        since_yield = 0;
                        tokio::task::yield_now().await;
                        clock = Instant::now();
                    }
                }
                busy += clock.elapsed();
                let frames = (samples.len() / layout.channels) as u64;
                frames_in += frames;
                frames_out += (cleaned.len() / channels_out) as u64;
                state
                    .metrics
                    .audio(Endpoint::Stream, frames, layout.sample_rate, busy);

                let mut sent = 0;
                if !cleaned.is_empty() {
                    let mut encoded = Vec::with_capacity(cleaned.len() * layout.format.bytes());
                    layout.format.encode(&cleaned, &mut encoded);
                    sent = encoded.len();
                    if !send(&mut socket, Message::Binary(Bytes::from(encoded)), idle).await {
                        state.metrics.failed();
                        return;
                    }
                }
                state
                    .metrics
                    .bytes(Endpoint::Stream, data.len() as u64, sent as u64);

                for (due, peak) in events {
                    let event = json!({
                        "type": "vad",
                        "time": due as f64 / 100.0,
                        "speech_probability": (peak as f64 * 1000.0).round() / 1000.0,
                    });
                    if !send(&mut socket, Message::Text(event.to_string().into()), idle).await {
                        state.metrics.failed();
                        return;
                    }
                }
                if echo_ahead > 0 && frames_in >= echo_due {
                    echo_due = frames_in + ECHO_EVENT_SECONDS * layout.sample_rate as u64;
                    let event = json!({ "type": "echo", "ahead_ms": 10 * echo_ahead });
                    if !send(&mut socket, Message::Text(event.to_string().into()), idle).await {
                        state.metrics.failed();
                        return;
                    }
                }

                // Do not keep the memory of an unusually large message.
                const KEEP: usize = 1 << 16;
                if samples.capacity() > KEEP {
                    samples = Vec::new();
                }
                if cleaned.capacity() > KEEP {
                    cleaned = Vec::new();
                }
            }
            Message::Text(text) => {
                let reply = match control(text.as_str()) {
                    Ok(Control::Finish) => {
                        cleaned.clear();
                        denoiser.finish(&mut cleaned);
                        frames_out += (cleaned.len() / channels_out) as u64;
                        if !cleaned.is_empty() {
                            let mut encoded =
                                Vec::with_capacity(cleaned.len() * layout.format.bytes());
                            layout.format.encode(&cleaned, &mut encoded);
                            state
                                .metrics
                                .bytes(Endpoint::Stream, 0, encoded.len() as u64);
                            if !send(&mut socket, Message::Binary(Bytes::from(encoded)), idle).await
                            {
                                state.metrics.failed();
                                return;
                            }
                        }
                        let done = json!({
                            "type": "finished",
                            "frames_in": frames_in,
                            "frames_out": frames_out,
                        });
                        if send(&mut socket, Message::Text(done.to_string().into()), idle).await {
                            close(&mut socket, close::NORMAL, "finished").await;
                        }
                        return;
                    }
                    Ok(Control::Reset) => {
                        denoiser.reset();
                        deframer.reset();
                        frames_in = 0;
                        frames_out = 0;
                        vad_peak = 0.0;
                        vad_frames_seen = 0;
                        vad_due = params.vad_frames as u64;
                        echo_due = 0;
                        json!({ "type": "reset" })
                    }
                    Ok(Control::Configure { attenuation_db }) => {
                        match denoiser.set_attenuation_limit_db(attenuation_db) {
                            Ok(()) => {
                                json!({ "type": "configured", "attenuation_db": attenuation_db })
                            }
                            Err(error) => {
                                json!({ "type": "error", "code": "bad_parameter", "message": error.to_string() })
                            }
                        }
                    }
                    Err(error) => {
                        json!({ "type": "error", "code": error.code, "message": error.message })
                    }
                };
                if !send(&mut socket, Message::Text(reply.to_string().into()), idle).await {
                    state.metrics.failed();
                    return;
                }
            }
            Message::Close(_) => {
                // The reply is queued by the protocol layer and goes out
                // while waiting for the connection to end.
                linger(&mut socket).await;
                return;
            }
            // Pings are answered by the protocol layer.
            Message::Ping(_) | Message::Pong(_) => {}
        }
    }
}

/// Send one message, giving up on a client that does not read for `limit`.
async fn send(socket: &mut WebSocket, message: Message, limit: Duration) -> bool {
    matches!(timeout(limit, socket.send(message)).await, Ok(Ok(())))
}

/// A control message from the client.
#[derive(Debug, PartialEq)]
enum Control {
    /// Flush what is still inside the engine and close.
    Finish,
    /// Forget everything heard so far, as if newly connected.
    Reset,
    /// Change settings while running.
    Configure { attenuation_db: f32 },
}

fn control(text: &str) -> Result<Control, ApiError> {
    let value: Value = serde_json::from_str(text).map_err(|_| {
        ApiError::bad_request(
            "bad_message",
            "text messages must be JSON objects with a \"type\"",
        )
    })?;
    match value.get("type").and_then(Value::as_str) {
        Some("finish") => Ok(Control::Finish),
        Some("reset") => Ok(Control::Reset),
        Some("configure") => {
            let db = value
                .get("attenuation_db")
                .and_then(Value::as_f64)
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "bad_parameter",
                        "configure needs a numeric attenuation_db",
                    )
                })? as f32;
            check_attenuation(db)?;
            Ok(Control::Configure { attenuation_db: db })
        }
        Some(other) => Err(ApiError::bad_request(
            "unknown_type",
            format!("unknown message type '{other}': use configure, reset or finish"),
        )),
        None => Err(ApiError::bad_request(
            "bad_message",
            "text messages must be JSON objects with a \"type\"",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_messages_are_parsed() {
        assert_eq!(control(r#"{"type":"finish"}"#).unwrap(), Control::Finish);
        assert_eq!(
            control(r#"{"type":"reset","extra":1}"#).unwrap(),
            Control::Reset
        );
        assert_eq!(
            control(r#"{"type":"configure","attenuation_db":12}"#).unwrap(),
            Control::Configure {
                attenuation_db: 12.0
            }
        );
        assert_eq!(control("finish").unwrap_err().code, "bad_message");
        assert_eq!(control("[1,2]").unwrap_err().code, "bad_message");
        assert_eq!(
            control(r#"{"type":"dance"}"#).unwrap_err().code,
            "unknown_type"
        );
        assert_eq!(
            control(r#"{"type":"configure"}"#).unwrap_err().code,
            "bad_parameter"
        );
        assert_eq!(
            control(r#"{"type":"configure","attenuation_db":500}"#)
                .unwrap_err()
                .code,
            "bad_parameter"
        );
    }
}
