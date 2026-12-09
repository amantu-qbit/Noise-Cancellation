//! `POST /v1/denoise`: suppress noise in an uploaded recording.
//!
//! The body is a WAV file, or raw PCM when the query gives its layout. The
//! reply has the same layout and length and is produced while the upload is
//! still arriving, so memory use does not grow with the length of the
//! recording as long as the client reads while it sends.
//!
//! Unlike a live stream, an upload can be looked at before it is answered:
//! the noise is first learned from its opening seconds (`prime`, three by
//! default), so speech at the very start is kept. The reply therefore
//! begins only once that much has arrived.

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, BodyDataStream, Bytes};
use axum::extract::{RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use quell::wav::{WavDecoder, WavError, WavSpec, WavWriter};
use quell::{Alignment, MultiChannelDenoiser};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit};
use tokio::time::timeout;

use crate::error::ApiError;
use crate::metrics::{Endpoint, Rejection};
use crate::params::{check_layout, BatchParams, Deframer, PcmLayout};
use crate::AppState;

/// Largest piece of the reply handed to the connection at once.
const REPLY_CHUNK_BYTES: usize = 64 << 10;
/// Audio is fed to the suppressor in pieces of at most this many samples,
/// yielding to other tasks in between.
const SLICE_SAMPLES: usize = 1 << 14;

type ReplySender = mpsc::Sender<Result<Bytes, io::Error>>;

pub(crate) async fn handle(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if !state
        .config
        .accepts(crate::api_key(&headers, query.as_deref()).as_deref())
    {
        state.metrics.rejected(Rejection::Unauthorized);
        return ApiError::unauthorized().into_response();
    }
    let reject = |error: ApiError| {
        state.metrics.rejected(Rejection::BadRequest);
        error.into_response()
    };
    let params = match BatchParams::parse(query.as_deref(), &state.config) {
        Ok(params) => params,
        Err(error) => return reject(error),
    };
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > state.config.max_body_bytes) {
        return reject(ApiError::too_large(state.config.max_body_bytes));
    }
    let Ok(permit) = state.batch_slots.clone().try_acquire_owned() else {
        state.metrics.rejected(Rejection::AtCapacity);
        return ApiError::at_capacity("batch requests").into_response();
    };

    // The job reports the outcome of reading the header, then streams the
    // reply through a bounded queue.
    let (head_tx, head_rx) = oneshot::channel();
    let slots = (state.config.batch_buffer_bytes / REPLY_CHUNK_BYTES).max(4);
    let (reply_tx, mut reply_rx) = mpsc::channel(slots);
    tokio::spawn(job(state.clone(), params, body, head_tx, reply_tx, permit));

    match head_rx.await {
        Ok(Ok(content_type)) => {
            let stream = futures_util::stream::poll_fn(move |cx| reply_rx.poll_recv(cx));
            let mut response = Response::new(Body::from_stream(stream));
            response
                .headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            response
        }
        Ok(Err(error)) => reject(error),
        Err(_) => ApiError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal",
            message: "the request could not be processed".into(),
        }
        .into_response(),
    }
}

/// Where the samples of a request come from.
enum Source {
    Wav(WavDecoder),
    Raw(Deframer, PcmLayout),
}

impl Source {
    fn push(&mut self, bytes: &[u8], out: &mut Vec<f32>) -> Result<(), ApiError> {
        match self {
            Source::Wav(decoder) => decoder.push(bytes, out).map(|_| ()).map_err(wav_error),
            Source::Raw(deframer, _) => {
                deframer.push(bytes, out);
                Ok(())
            }
        }
    }

    /// Sample rate and channel count, once known.
    fn layout(&self) -> Option<(u32, usize)> {
        match self {
            Source::Wav(decoder) => decoder
                .spec()
                .map(|spec| (spec.sample_rate, spec.channels as usize)),
            Source::Raw(_, layout) => Some((layout.sample_rate, layout.channels)),
        }
    }
}

fn wav_error(error: WavError) -> ApiError {
    match error {
        WavError::Unsupported(what) => ApiError {
            status: StatusCode::UNSUPPORTED_MEDIA_TYPE,
            code: "unsupported_wav",
            message: format!("unsupported WAV encoding: {what}"),
        },
        other => ApiError::bad_request(
            "bad_wav",
            format!("the body is not a readable WAV file: {other}"),
        ),
    }
}

/// Where the cleaned samples go.
enum Sink {
    Wav(WavWriter<Vec<u8>>),
    Raw(PcmLayout, Vec<u8>),
}

impl Sink {
    /// Encode samples and return the bytes that are ready to send.
    fn write(&mut self, samples: &[f32]) -> Vec<u8> {
        match self {
            Sink::Wav(writer) => {
                // Writing to a vector cannot fail.
                let _ = writer.write_samples(samples);
                std::mem::take(writer.get_mut())
            }
            Sink::Raw(layout, buffer) => {
                layout.format.encode(samples, buffer);
                std::mem::take(buffer)
            }
        }
    }
}

enum Chunk {
    Data(Bytes),
    End,
    Failed(&'static str),
}

async fn next_chunk(body: &mut BodyDataStream, idle: Duration) -> Chunk {
    match timeout(idle, body.next()).await {
        Err(_) => Chunk::Failed("timed out waiting for the upload"),
        Ok(None) => Chunk::End,
        Ok(Some(Ok(bytes))) => Chunk::Data(bytes),
        Ok(Some(Err(_))) => Chunk::Failed("the upload was interrupted"),
    }
}

/// Queue bytes of the reply. Fails when the client is gone or has not read
/// for the idle timeout while the queue was full.
async fn reply(tx: &ReplySender, bytes: Vec<u8>, idle: Duration) -> Result<usize, &'static str> {
    let total = bytes.len();
    let mut bytes = Bytes::from(bytes);
    while !bytes.is_empty() {
        let piece = bytes.split_to(bytes.len().min(REPLY_CHUNK_BYTES));
        match timeout(idle, tx.send(Ok(piece))).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err("the client went away"),
            Err(_) => return Err("the client stopped reading"),
        }
    }
    Ok(total)
}

async fn job(
    state: Arc<AppState>,
    params: BatchParams,
    body: Body,
    head: oneshot::Sender<Result<&'static str, ApiError>>,
    tx: ReplySender,
    _permit: OwnedSemaphorePermit,
) {
    let _active = state.metrics.begin(Endpoint::Batch);
    let idle = state.config.idle_timeout;
    let limit = state.config.max_body_bytes;
    let mut body = body.into_data_stream();
    let mut source = match params.raw {
        Some(layout) => Source::Raw(Deframer::new(layout), layout),
        None => Source::Wav(WavDecoder::new()),
    };
    let mut samples: Vec<f32> = Vec::new();
    let mut received: u64 = 0;

    // Read until the layout of the audio is known.
    let (sample_rate, channels) = loop {
        if let Some(layout) = source.layout() {
            break layout;
        }
        let outcome = match next_chunk(&mut body, idle).await {
            Chunk::Data(bytes) => {
                received += bytes.len() as u64;
                if received > limit {
                    Err(ApiError::too_large(limit))
                } else {
                    source.push(&bytes, &mut samples)
                }
            }
            Chunk::End => Err(match &source {
                Source::Wav(decoder) => decoder
                    .finish()
                    .map_err(wav_error)
                    .err()
                    .unwrap_or_else(|| ApiError::bad_request("bad_wav", "the body is empty")),
                Source::Raw(..) => ApiError::bad_request("bad_body", "the body is empty"),
            }),
            Chunk::Failed(why) => Err(ApiError::bad_request("bad_body", why)),
        };
        if let Err(error) = outcome {
            let _ = head.send(Err(error));
            return;
        }
    };
    if let Err(error) = check_layout(sample_rate, channels, &state.config) {
        let _ = head.send(Err(error));
        return;
    }
    let config = params.engine.config(sample_rate);
    let mut denoiser = match MultiChannelDenoiser::new(config, channels, Alignment::Aligned) {
        Ok(denoiser) => denoiser,
        Err(error) => {
            let _ = head.send(Err(ApiError::bad_request(
                "bad_parameter",
                error.to_string(),
            )));
            return;
        }
    };

    // The reply mirrors the request: raw PCM for raw PCM; for a WAV file, a
    // WAV file of the same length in the nearest format that can be written.
    let (mut sink, content_type, mut pending) = match &source {
        Source::Raw(_, layout) => (
            Sink::Raw(*layout, Vec::new()),
            "application/octet-stream",
            Vec::new(),
        ),
        Source::Wav(decoder) => {
            let spec: WavSpec = decoder.spec().expect("layout is known").writable();
            let writer = match decoder.declared_samples() {
                Some(total) => WavWriter::with_length(Vec::new(), spec, total),
                None => WavWriter::new_streaming(Vec::new(), spec),
            };
            let mut writer = match writer {
                Ok(writer) => writer,
                Err(error) => {
                    let _ = head.send(Err(ApiError::bad_request("bad_wav", error.to_string())));
                    return;
                }
            };
            let header = std::mem::take(writer.get_mut());
            (Sink::Wav(writer), "audio/wav", header)
        }
    };
    if head.send(Ok(content_type)).is_err() {
        // The client went away before the reply began.
        return;
    }

    // From here on the status line is out; a failure can only cut the reply
    // short, which the client sees as an incomplete transfer.
    let mut cleaned: Vec<f32> = Vec::new();
    let mut sent: u64 = 0;
    // The opening is held back until there is enough of it to learn the
    // noise from, or the upload has ended.
    let prime = params.prime_samples(sample_rate, channels);
    let slice = (SLICE_SAMPLES / (denoiser.frame_size() * channels)).max(1)
        * denoiser.frame_size()
        * channels;
    let mut primed = prime == 0;
    let mut ended = false;
    let failure = loop {
        let mut busy = Duration::ZERO;
        if !primed && (ended || samples.len() >= prime) {
            let opening = &samples[..samples.len().min(prime)];
            for piece in opening.chunks(slice) {
                let clock = Instant::now();
                denoiser.prime(piece);
                busy += clock.elapsed();
                tokio::task::yield_now().await;
            }
            primed = true;
        }
        if primed {
            // Suppress what has been decoded.
            cleaned.clear();
            let mut slices = samples.chunks(slice).peekable();
            while let Some(piece) = slices.next() {
                let clock = Instant::now();
                denoiser.process(piece, &mut cleaned);
                busy += clock.elapsed();
                if slices.peek().is_some() {
                    tokio::task::yield_now().await;
                }
            }
            state.metrics.audio(
                Endpoint::Batch,
                (samples.len() / channels) as u64,
                sample_rate,
                busy,
            );
            samples.clear();
            pending.extend_from_slice(&sink.write(&cleaned));
        }
        if !pending.is_empty() {
            match reply(&tx, std::mem::take(&mut pending), idle).await {
                Ok(n) => sent += n as u64,
                Err(why) => break Some(why),
            }
        }
        if ended {
            break None;
        }
        // Give streams a turn between pieces of a fast upload.
        tokio::task::yield_now().await;

        match next_chunk(&mut body, idle).await {
            Chunk::Data(bytes) => {
                received += bytes.len() as u64;
                if received > limit {
                    break Some("the upload exceeds the size limit");
                }
                if source.push(&bytes, &mut samples).is_err() {
                    break Some("the upload is not valid audio");
                }
            }
            Chunk::End => ended = true,
            Chunk::Failed(why) => break Some(why),
        }
    };
    state.metrics.bytes(Endpoint::Batch, received, sent);

    match failure {
        None => {
            cleaned.clear();
            denoiser.finish(&mut cleaned);
            let tail = sink.write(&cleaned);
            match reply(&tx, tail, idle).await {
                Ok(n) => state.metrics.bytes(Endpoint::Batch, 0, n as u64),
                Err(_) => state.metrics.failed(),
            }
        }
        Some(why) => {
            state.metrics.failed();
            let _ = tx.send(Err(io::Error::other(why))).await;
        }
    }
}
