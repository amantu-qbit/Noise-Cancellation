//! `POST /v1/denoise`: suppress noise in an uploaded recording.
//!
//! The body is a WAV file, or raw PCM when the query gives its layout. The
//! reply has the same layout and length, but for the channel of a loudspeaker
//! whose echo was to be removed, and is produced while the upload is
//! still arriving, so memory use does not grow with the length of the
//! recording as long as the client reads while it sends.
//!
//! Unlike a live stream, an upload can be looked at before it is answered:
//! the noise is first learned from its opening seconds (`prime`, three by
//! default), so speech at the very start is kept. The reply therefore
//! begins only once that much has arrived.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use axum::body::{Body, BodyDataStream, Bytes};
use axum::extract::{RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use quell::wav::{WavDecoder, WavError, WavSpec, WavWriter};
use quell::Alignment;
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};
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

/// The way out for the reply. Every piece carries its share of the byte
/// budget, which is returned when the connection has taken the piece, so
/// that what waits for a slow reader is limited in bytes however small the
/// pieces are.
struct ReplyQueue {
    tx: mpsc::UnboundedSender<(Bytes, OwnedSemaphorePermit)>,
    budget: Arc<Semaphore>,
    /// Largest piece: no larger than the whole budget.
    piece: usize,
    /// Set once the last byte of a sound reply is queued. A reply that ends
    /// without it is cut off, so that the client sees an incomplete transfer.
    complete: Arc<AtomicBool>,
}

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
    let bytes = state
        .config
        .batch_buffer_bytes
        .clamp(1024, Semaphore::MAX_PERMITS.min(u32::MAX as usize));
    let (reply_tx, mut reply_rx) = mpsc::unbounded_channel();
    let complete = Arc::new(AtomicBool::new(false));
    let queue = ReplyQueue {
        tx: reply_tx,
        budget: Arc::new(Semaphore::new(bytes)),
        piece: bytes.min(REPLY_CHUNK_BYTES),
        complete: complete.clone(),
    };
    tokio::spawn(job(state.clone(), params, body, head_tx, queue, permit));

    match head_rx.await {
        Ok(Ok(content_type)) => {
            let mut reported = false;
            let stream = futures_util::stream::poll_fn(move |cx| match reply_rx.poll_recv(cx) {
                Poll::Ready(Some((piece, _share))) => Poll::Ready(Some(Ok(piece))),
                Poll::Ready(None) if !reported && !complete.load(Ordering::Acquire) => {
                    reported = true;
                    Poll::Ready(Some(Err(io::Error::other("the reply was cut short"))))
                }
                Poll::Ready(None) => Poll::Ready(None),
                Poll::Pending => Poll::Pending,
            });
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

    /// Check that a body which has ended told the layout of its audio.
    fn finish(&self) -> Result<(), ApiError> {
        match self {
            Source::Wav(decoder) => decoder.finish().map_err(wav_error),
            Source::Raw(..) => Ok(()),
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

async fn next_chunk(body: &mut BodyDataStream, idle: Duration, deadline: Instant) -> Chunk {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Chunk::Failed("the request took too long");
    }
    match timeout(idle.min(left), body.next()).await {
        Err(_) if left <= idle => Chunk::Failed("the request took too long"),
        Err(_) => Chunk::Failed("timed out waiting for the upload"),
        Ok(None) => Chunk::End,
        Ok(Some(Ok(bytes))) => Chunk::Data(bytes),
        Ok(Some(Err(_))) => Chunk::Failed("the upload was interrupted"),
    }
}

/// Queue bytes of the reply. Fails when the client is gone or has not read
/// for the idle timeout while the queue was full.
async fn reply(queue: &ReplyQueue, bytes: Vec<u8>, idle: Duration) -> Result<usize, &'static str> {
    let total = bytes.len();
    let mut bytes = Bytes::from(bytes);
    while !bytes.is_empty() {
        let piece = bytes.split_to(bytes.len().min(queue.piece));
        let share = queue.budget.clone().acquire_many_owned(piece.len() as u32);
        let share = match timeout(idle, share).await {
            Ok(Ok(share)) => share,
            Ok(Err(_)) => return Err("the client went away"),
            Err(_) => return Err("the client stopped reading"),
        };
        if queue.tx.send((piece, share)).is_err() {
            return Err("the client went away");
        }
    }
    Ok(total)
}

async fn job(
    state: Arc<AppState>,
    params: BatchParams,
    body: Body,
    head: oneshot::Sender<Result<&'static str, ApiError>>,
    queue: ReplyQueue,
    _permit: OwnedSemaphorePermit,
) {
    let _active = state.metrics.begin(Endpoint::Batch);
    let idle = state.config.idle_timeout;
    let deadline = Instant::now() + state.config.batch_timeout;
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
        let outcome = match next_chunk(&mut body, idle, deadline).await {
            Chunk::Data(bytes) => {
                received += bytes.len() as u64;
                if received > limit {
                    Err(ApiError::too_large(limit))
                } else {
                    source.push(&bytes, &mut samples)
                }
            }
            Chunk::End => source.finish(),
            Chunk::Failed(why) => Err(ApiError::bad_request("bad_body", why)),
        };
        if let Err(error) = outcome {
            let _ = head.send(Err(error));
            return;
        }
    };
    let sound = check_layout(sample_rate, channels, &state.config)
        .and_then(|()| params.engine.check_channels(channels));
    if let Err(error) = sound {
        let _ = head.send(Err(error));
        return;
    }
    let made = params
        .engine
        .denoiser(sample_rate, channels, Alignment::Aligned);
    let mut denoiser = match made {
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
    // The length that the header of the reply promises, in samples.
    let mut promised: Option<u64> = None;
    let (mut sink, content_type, mut pending) = match &source {
        Source::Raw(_, layout) => (
            Sink::Raw(*layout, Vec::new()),
            "application/octet-stream",
            Vec::new(),
        ),
        Source::Wav(decoder) => {
            let spec = WavSpec {
                channels: denoiser.channels() as u16,
                ..decoder.spec().expect("layout is known").writable()
            };
            // Whole sample frames only, as the decoder delivers them.
            promised = decoder
                .declared_samples()
                .map(|total| total / channels as u64 * denoiser.channels() as u64);
            let writer = match promised {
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
    let mut written: u64 = 0;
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
            written += cleaned.len() as u64;
            pending.extend_from_slice(&sink.write(&cleaned));
        }
        if !pending.is_empty() {
            match reply(&queue, std::mem::take(&mut pending), idle).await {
                Ok(n) => sent += n as u64,
                Err(why) => break Some(why),
            }
        }
        if ended {
            break None;
        }
        // Give streams a turn between pieces of a fast upload.
        tokio::task::yield_now().await;

        match next_chunk(&mut body, idle, deadline).await {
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
            written += cleaned.len() as u64;
            let mut tail = sink.write(&cleaned);
            if let Sink::Wav(writer) = &mut sink {
                let _ = writer.pad();
                tail.extend_from_slice(&std::mem::take(writer.get_mut()));
            }
            // A file that ends before its header said it would has a reply
            // whose header promises too much: that reply is not complete.
            let whole = promised.is_none_or(|total| total == written);
            match reply(&queue, tail, idle).await {
                Ok(n) if whole => {
                    state.metrics.bytes(Endpoint::Batch, 0, n as u64);
                    queue.complete.store(true, Ordering::Release);
                }
                Ok(n) => {
                    state.metrics.bytes(Endpoint::Batch, 0, n as u64);
                    state.metrics.failed();
                }
                Err(_) => state.metrics.failed(),
            }
        }
        // Dropping the queue without marking it complete cuts the reply off.
        Some(_) => state.metrics.failed(),
    }
}
