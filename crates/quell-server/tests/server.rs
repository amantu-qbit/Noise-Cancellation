//! End-to-end tests against a real server on a loopback port.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use quell::synth::{mix_at_snr, speech_like, white_noise, Rng};
use quell::wav::{self, WavSpec};
use quell::{Alignment, Config, Model, MultiChannelDenoiser};
use quell_server::client::{self, metric};
use quell_server::{SampleFormat, ServerConfig};
use serde_json::Value;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const WAIT: Duration = Duration::from_secs(20);

struct TestServer {
    addr: String,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<std::io::Result<()>>,
}

impl TestServer {
    async fn start(config: ServerConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(quell_server::serve(listener, config, async move {
            let _ = stopped.await;
        }));
        Self {
            addr,
            stop: Some(stop),
            task,
        }
    }

    fn ws(&self, query: &str) -> String {
        format!("ws://{}/v1/stream?{query}", self.addr)
    }

    async fn metric(&self, series: &str) -> f64 {
        let page = client::get(&self.addr, "/metrics").await.unwrap();
        assert_eq!(page.status, 200);
        metric(&page.text(), series).unwrap_or_else(|| panic!("no metric {series}"))
    }
}

/// One second and a half of speech-like sound in white noise.
fn noisy(sample_rate: u32, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let len = sample_rate as usize * 3 / 2;
    let speech = speech_like(&mut rng, sample_rate, len);
    let noise = white_noise(&mut rng, len, 0.05);
    mix_at_snr(&speech, &noise, 10.0)
}

fn encode(format: SampleFormat, samples: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::new();
    format.encode(samples, &mut bytes);
    bytes
}

/// What the library produces for the bytes a client sends.
fn reference(
    format: SampleFormat,
    sample_rate: u32,
    channels: usize,
    alignment: Alignment,
    config: impl Fn(Config) -> Config,
    sent: &[u8],
) -> Vec<u8> {
    let mut samples = Vec::new();
    format.decode(sent, &mut samples);
    let mut denoiser =
        MultiChannelDenoiser::new(config(Config::new(sample_rate)), channels, alignment).unwrap();
    let mut out = Vec::new();
    denoiser.process(&samples, &mut out);
    denoiser.finish(&mut out);
    encode(format, &out)
}

async fn next(socket: &mut Socket) -> Message {
    timeout(WAIT, socket.next())
        .await
        .expect("timed out waiting for a message")
        .expect("connection ended")
        .expect("receive failed")
}

async fn next_json(socket: &mut Socket) -> Value {
    match next(socket).await {
        Message::Text(text) => serde_json::from_str(text.as_str()).unwrap(),
        other => panic!("expected a text message, got {other:?}"),
    }
}

async fn connect(url: &str) -> Socket {
    let (mut socket, _) = connect_async(url).await.unwrap();
    let ready = next_json(&mut socket).await;
    assert_eq!(ready["type"], "ready");
    socket
}

/// Send `finish`, and collect audio until the server confirms and closes.
async fn finish(socket: &mut Socket, audio: &mut Vec<u8>) -> Value {
    socket
        .send(Message::text(r#"{"type":"finish"}"#))
        .await
        .unwrap();
    let mut finished = None;
    loop {
        match next(socket).await {
            Message::Binary(data) => audio.extend_from_slice(&data),
            Message::Text(text) => finished = Some(serde_json::from_str(text.as_str()).unwrap()),
            Message::Close(frame) => {
                assert_eq!(frame.unwrap().code, CloseCode::Normal);
                break;
            }
            _ => {}
        }
    }
    finished.expect("no finished message")
}

/// The HTTP status a WebSocket handshake was refused with.
async fn refused(url: &str) -> u16 {
    match connect_async(url).await {
        Err(WsError::Http(response)) => response.status().as_u16(),
        other => panic!("expected the handshake to be refused, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_info_metrics_and_unknown_paths() {
    let server = TestServer::start(ServerConfig::default()).await;

    let health = client::get(&server.addr, "/healthz").await.unwrap();
    assert_eq!((health.status, health.text().as_str()), (200, "ok\n"));

    let info = client::get(&server.addr, "/v1/info").await.unwrap();
    assert_eq!(info.status, 200);
    assert_eq!(info.header("content-type"), Some("application/json"));
    let info: Value = serde_json::from_slice(&info.body).unwrap();
    assert_eq!(info["version"], quell::VERSION);
    assert_eq!(info["auth_required"], false);
    assert_eq!(info["limits"]["max_channels"], 8);
    assert_eq!(info["model"], "neural");
    assert_eq!(info["latency_ms"], 20);
    assert_eq!(
        info["models"],
        serde_json::json!([
            {"name": "neural", "latency_ms": 20},
            {"name": "statistical", "latency_ms": 10},
        ])
    );

    let metrics = client::get(&server.addr, "/metrics").await.unwrap();
    assert_eq!(metrics.status, 200);
    assert!(metrics
        .header("content-type")
        .unwrap()
        .starts_with("text/plain"));
    assert!(metrics.text().contains("quell_build_info{"));

    let missing = client::get(&server.addr, "/v2/nothing").await.unwrap();
    assert_eq!(missing.status, 404);
    let body: Value = serde_json::from_slice(&missing.body).unwrap();
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_returns_exactly_what_the_library_computes() {
    a_stream_matches_the_library(Model::Neural, "sample_rate=16000", 2).await;
    let query = "sample_rate=16000&model=statistical";
    a_stream_matches_the_library(Model::Statistical, query, 1).await;
}

async fn a_stream_matches_the_library(model: Model, query: &str, frames_late: u64) {
    let server = TestServer::start(ServerConfig::default()).await;
    let (mut socket, _) = connect_async(server.ws(query)).await.unwrap();
    let ready = next_json(&mut socket).await;
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["model"], model.name());
    assert_eq!(ready["sample_rate"], 16000);
    assert_eq!(ready["channels"], 1);
    assert_eq!(ready["format"], "s16le");
    assert_eq!(ready["frame_samples"], 160);
    assert_eq!(ready["latency_ms"], 10 * frames_late);

    // Messages of two whole frames: each is answered by one of equal size.
    let sent = encode(SampleFormat::S16le, &noisy(16000, 1));
    let mut received = Vec::new();
    for chunk in sent.chunks(640) {
        socket.send(Message::binary(chunk.to_vec())).await.unwrap();
        match next(&mut socket).await {
            Message::Binary(data) => {
                assert_eq!(data.len(), chunk.len());
                received.extend_from_slice(&data);
            }
            other => panic!("expected audio, got {other:?}"),
        }
    }
    let finished = finish(&mut socket, &mut received).await;
    assert_eq!(finished["frames_in"], 24000);
    assert_eq!(finished["frames_out"], 24000 + 160 * frames_late);

    let want = reference(
        SampleFormat::S16le,
        16000,
        1,
        Alignment::Streaming,
        |c| c.model(model),
        &sent,
    );
    assert_eq!(received.len(), want.len());
    assert!(received == want, "stream output differs from the library");

    // And it did remove noise: the output is clearly quieter than the input.
    let energy = |bytes: &[u8]| {
        let mut samples = Vec::new();
        SampleFormat::S16le.decode(bytes, &mut samples);
        samples.iter().map(|s| (*s as f64).powi(2)).sum::<f64>()
    };
    assert!(energy(&received) < 0.9 * energy(&sent));

    assert_eq!(
        server
            .metric("quell_requests_total{endpoint=\"stream\"}")
            .await,
        1.0
    );
    assert_eq!(
        server
            .metric("quell_audio_seconds_total{endpoint=\"stream\"}")
            .await,
        1.5
    );
    assert_eq!(
        server
            .metric("quell_received_bytes_total{endpoint=\"stream\"}")
            .await,
        sent.len() as f64
    );
    assert_eq!(
        server
            .metric("quell_sent_bytes_total{endpoint=\"stream\"}")
            .await,
        received.len() as f64
    );
    assert!(
        server
            .metric("quell_processing_seconds_total{endpoint=\"stream\"}")
            .await
            > 0.0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_accepts_any_chunking_channels_and_floats() {
    let server = TestServer::start(ServerConfig::default()).await;
    let query = "sample_rate=48000&channels=2&format=f32le&attenuation_db=18&high_pass=false";
    let mut socket = connect(&server.ws(query)).await;

    // Interleave two different channels and cut the bytes at odd places.
    let (left, right) = (noisy(48000, 2), noisy(48000, 3));
    let interleaved: Vec<f32> = left
        .iter()
        .zip(&right)
        .flat_map(|(l, r)| [*l, *r])
        .collect();
    let sent = encode(SampleFormat::F32le, &interleaved);
    let mut received = Vec::new();
    for chunk in sent.chunks(1001) {
        socket.send(Message::binary(chunk.to_vec())).await.unwrap();
    }
    finish(&mut socket, &mut received).await;

    let want = reference(
        SampleFormat::F32le,
        48000,
        2,
        Alignment::Streaming,
        |c| c.attenuation_limit_db(18.0).high_pass(false),
        &sent,
    );
    assert_eq!(received.len(), want.len());
    assert!(received == want, "stream output differs from the library");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_voice_is_improved_on_request() {
    let server = TestServer::start(ServerConfig::default()).await;
    let format = SampleFormat::F32le;
    // Two microphones, one of which is further away.
    let quiet: Vec<f32> = noisy(48000, 14)
        .iter()
        .flat_map(|x| [0.1 * x, 0.05 * x])
        .collect();
    let sent = encode(format, &quiet);
    let want = |alignment| {
        let better = |c: Config| c.voice_enhancement(true);
        reference(format, 16000, 2, alignment, better, &sent)
    };

    let query = "sample_rate=16000&channels=2&format=f32le";
    let (mut plain, _) = connect_async(server.ws(query)).await.unwrap();
    assert_eq!(next_json(&mut plain).await["voice"], false);
    let query = format!("{query}&voice=true");
    let (mut socket, _) = connect_async(server.ws(&query)).await.unwrap();
    assert_eq!(next_json(&mut socket).await["voice"], true);
    let mut received = Vec::new();
    for chunk in sent.chunks(3001) {
        socket.send(Message::binary(chunk.to_vec())).await.unwrap();
    }
    finish(&mut socket, &mut received).await;
    assert!(received == want(Alignment::Streaming));

    let path = format!("/v1/denoise?{query}&prime=0");
    let reply = client::request(&server.addr, "POST", &path, &[], &sent)
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    assert!(reply.body == want(Alignment::Aligned));
}

/// Somebody talking, the loudspeaker, and the microphone that hears both.
fn call(sample_rate: u32) -> (Vec<f32>, Vec<f32>) {
    let (near, played) = (noisy(sample_rate, 21), noisy(sample_rate, 22));
    let later = sample_rate as usize / 10;
    let heard = near
        .iter()
        .enumerate()
        .map(|(i, x)| {
            0.3 * x
                + if i < later {
                    0.0
                } else {
                    0.5 * played[i - later]
                }
        })
        .collect();
    (heard, played)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_echo_of_the_last_channel_is_removed_and_it_does_not_come_back() {
    let server = TestServer::start(ServerConfig::default()).await;
    let (heard, played) = call(16000);
    let interleaved: Vec<f32> = heard
        .iter()
        .zip(&played)
        .flat_map(|(h, p)| [*h, *p])
        .collect();
    let format = SampleFormat::F32le;
    let sent = encode(format, &interleaved);
    let want = |alignment| {
        let config = Config::new(16000).echo_cancellation(true);
        let mut denoiser = quell::StreamDenoiser::new(config, alignment).unwrap();
        let mut out = Vec::new();
        for (played, heard) in played.chunks(500).zip(heard.chunks(500)) {
            denoiser.play(played);
            denoiser.process(heard, &mut out);
        }
        denoiser.finish(&mut out);
        encode(format, &out)
    };

    // As a stream, with events, cut at odd places.
    let query = "sample_rate=16000&channels=2&format=f32le&echo=true&vad=100";
    let (mut socket, _) = connect_async(&server.ws(query)).await.unwrap();
    let ready = next_json(&mut socket).await;
    assert_eq!(ready["channels"], 2);
    assert_eq!(ready["output_channels"], 1);
    let mut received = Vec::new();
    for chunk in sent.chunks(1003) {
        socket.send(Message::binary(chunk.to_vec())).await.unwrap();
    }
    socket
        .send(Message::text(r#"{"type":"finish"}"#))
        .await
        .unwrap();
    let mut events = 0;
    loop {
        match next(&mut socket).await {
            Message::Binary(data) => received.extend_from_slice(&data),
            Message::Text(text) if text.contains("vad") => events += 1,
            Message::Text(text) => {
                let done: Value = serde_json::from_str(text.as_str()).unwrap();
                assert_eq!(done["frames_in"], heard.len());
                assert_eq!(done["frames_out"], heard.len() + 320);
            }
            _ => break,
        }
    }
    assert_eq!(events, 15);
    assert!(received == want(Alignment::Streaming), "the stream differs");

    // As raw PCM and as a file.
    let path = "/v1/denoise?sample_rate=16000&channels=2&format=f32le&echo=true&prime=0";
    let reply = client::request(&server.addr, "POST", path, &[], &sent)
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    assert!(reply.body == want(Alignment::Aligned), "raw PCM differs");
    let file = wav::encode(WavSpec::float32(16000, 2), &interleaved).unwrap();
    let path = "/v1/denoise?echo=true&prime=0";
    let reply = client::request(&server.addr, "POST", path, &[], &file)
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    let (spec, samples) = wav::decode(&reply.body).unwrap();
    assert_eq!(spec, WavSpec::float32(16000, 1));
    assert!(
        encode(format, &samples) == want(Alignment::Aligned),
        "the file differs"
    );

    // The loudspeaker comes 30 ms too late, which is said, but not again and
    // again.
    let query = "sample_rate=16000&channels=2&format=f32le&echo=true";
    let mut socket = connect(&server.ws(query)).await;
    let late: Vec<f32> = heard[1600..]
        .iter()
        .zip(std::iter::repeat_n(&0.0, 480).chain(&played))
        .flat_map(|(h, p)| [*h, *p])
        .collect();
    for chunk in encode(format, &late).chunks(1280) {
        socket.send(Message::binary(chunk.to_vec())).await.unwrap();
    }
    let finish = Message::text(r#"{"type":"finish"}"#);
    socket.send(finish).await.unwrap();
    let mut told = Vec::new();
    while let Some(message) = next_or_end(&mut socket).await {
        if let Message::Text(text) = message {
            told.push(serde_json::from_str::<Value>(text.as_str()).unwrap());
        }
    }
    let finished = told.pop().unwrap();
    assert_eq!(finished["type"], "finished");
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["type"], "echo");
    assert!([30, 40].contains(&told[0]["ahead_ms"].as_i64().unwrap()));

    // One channel is not enough.
    let file = wav::encode(WavSpec::float32(16000, 1), &heard).unwrap();
    let reply = client::request(&server.addr, "POST", path, &[], &file)
        .await
        .unwrap();
    assert_eq!(reply.status, 400);
    assert!(reply.text().contains("bad_channels"));
    assert_eq!(
        refused(&server.ws("sample_rate=16000&echo=true")).await,
        400
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_telephone_stream_stays_in_its_own_code() {
    let server = TestServer::start(ServerConfig::default()).await;
    for format in [SampleFormat::MuLaw, SampleFormat::ALaw] {
        let query = format!("sample_rate=8000&format={format}");
        let mut socket = connect(&server.ws(&query)).await;
        let sent = encode(format, &noisy(8000, 1));
        let mut received = Vec::new();
        for chunk in sent.chunks(160) {
            socket.send(Message::binary(chunk.to_vec())).await.unwrap();
            match next(&mut socket).await {
                Message::Binary(data) => {
                    assert_eq!(data.len(), chunk.len());
                    received.extend_from_slice(&data);
                }
                other => panic!("expected audio, got {other:?}"),
            }
        }
        finish(&mut socket, &mut received).await;
        let want = reference(format, 8000, 1, Alignment::Streaming, |c| c, &sent);
        assert!(received == want, "{format} output differs from the library");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_server_decides_the_model_of_requests_that_do_not_name_one() {
    let config = ServerConfig {
        model: Model::Statistical,
        ..ServerConfig::default()
    };
    let server = TestServer::start(config).await;
    let info = client::get(&server.addr, "/v1/info").await.unwrap();
    let info: Value = serde_json::from_slice(&info.body).unwrap();
    assert_eq!(info["model"], "statistical");
    assert_eq!(info["latency_ms"], 10);
    for (query, model) in [
        ("sample_rate=16000", "statistical"),
        ("sample_rate=16000&model=neural", "neural"),
    ] {
        let (mut socket, _) = connect_async(server.ws(query)).await.unwrap();
        assert_eq!(next_json(&mut socket).await["model"], model, "{query}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_messages_configure_reset_and_report_errors() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut socket = connect(&server.ws("sample_rate=8000&high_pass=false")).await;

    socket
        .send(Message::text(r#"{"type":"configure","attenuation_db":0}"#))
        .await
        .unwrap();
    let reply = next_json(&mut socket).await;
    assert_eq!(reply["type"], "configured");
    assert_eq!(reply["attenuation_db"], 0.0);

    // With no attenuation allowed the stream is a pure 20 ms delay.
    let samples = noisy(8000, 4);
    let sent = encode(SampleFormat::S16le, &samples);
    let mut received = Vec::new();
    for chunk in sent.chunks(1600) {
        socket.send(Message::binary(chunk.to_vec())).await.unwrap();
        if let Message::Binary(data) = next(&mut socket).await {
            received.extend_from_slice(&data);
        }
    }
    let (mut input, mut output) = (Vec::new(), Vec::new());
    SampleFormat::S16le.decode(&sent, &mut input);
    SampleFormat::S16le.decode(&received, &mut output);
    assert_eq!(output.len(), input.len());
    let worst = input[..input.len() - 160]
        .iter()
        .zip(&output[160..])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(worst < 3.0 / 32768.0, "worst deviation {worst}");

    for (message, code) in [
        ("not json", "bad_message"),
        (r#"{"type":"dance"}"#, "unknown_type"),
        (
            r#"{"type":"configure","attenuation_db":"loud"}"#,
            "bad_parameter",
        ),
    ] {
        socket.send(Message::text(message)).await.unwrap();
        let reply = next_json(&mut socket).await;
        assert_eq!(reply["type"], "error", "{message}");
        assert_eq!(reply["code"], code, "{message}");
    }

    // After a reset the stream behaves like a new one.
    socket
        .send(Message::text(r#"{"type":"reset"}"#))
        .await
        .unwrap();
    assert_eq!(next_json(&mut socket).await["type"], "reset");
    let mut second = Vec::new();
    for chunk in sent.chunks(1600) {
        socket.send(Message::binary(chunk.to_vec())).await.unwrap();
        if let Message::Binary(data) = next(&mut socket).await {
            second.extend_from_slice(&data);
        }
    }
    assert!(
        second == received,
        "the stream after a reset differs from a fresh one"
    );

    // The same with noise suppression on: by now the stream knows this audio
    // well, and all of that has to be forgotten.
    for message in [
        r#"{"type":"configure","attenuation_db":24}"#,
        r#"{"type":"reset"}"#,
    ] {
        socket.send(Message::text(message)).await.unwrap();
        next_json(&mut socket).await;
    }
    let mut third = Vec::new();
    for chunk in sent.chunks(1600) {
        socket.send(Message::binary(chunk.to_vec())).await.unwrap();
        if let Message::Binary(data) = next(&mut socket).await {
            third.extend_from_slice(&data);
        }
    }
    let finished = finish(&mut socket, &mut third).await;
    assert_eq!(finished["frames_in"], 12000);
    let want = reference(
        SampleFormat::S16le,
        8000,
        1,
        Alignment::Streaming,
        |c| c.attenuation_limit_db(24.0).high_pass(false),
        &sent,
    );
    assert!(third == want, "something was left over after the reset");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn speech_probability_events_arrive_at_the_requested_interval() {
    let server = TestServer::start(ServerConfig::default()).await;
    let query = "sample_rate=16000&vad=100&model=statistical";
    let mut socket = connect(&server.ws(query)).await;

    // Half a second of faint noise, then a second of loud speech-like sound.
    let mut rng = Rng::new(9);
    let mut samples = white_noise(&mut rng, 8000, 0.003);
    let speech = speech_like(&mut rng, 16000, 16000);
    samples.extend(speech.iter().map(|s| s + 0.003 * rng.gaussian()));
    let sent = encode(SampleFormat::S16le, &samples);

    let mut events = Vec::new();
    let mut audio = Vec::new();
    for chunk in sent.chunks(320) {
        socket.send(Message::binary(chunk.to_vec())).await.unwrap();
    }
    socket
        .send(Message::text(r#"{"type":"finish"}"#))
        .await
        .unwrap();
    loop {
        match next(&mut socket).await {
            Message::Binary(data) => audio.extend_from_slice(&data),
            Message::Text(text) => {
                let value: Value = serde_json::from_str(text.as_str()).unwrap();
                if value["type"] == "vad" {
                    events.push(value);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    // 150 frames of 10 ms, one event per 10 frames.
    assert_eq!(events.len(), 15);
    let times: Vec<f64> = events.iter().map(|e| e["time"].as_f64().unwrap()).collect();
    for (i, time) in times.iter().enumerate() {
        assert!(
            (time - 0.1 * (i + 1) as f64).abs() < 1e-9,
            "event {i} at {time}"
        );
    }
    let probability = |i: usize| events[i]["speech_probability"].as_f64().unwrap();
    assert!((0..15).all(|i| (0.0..=1.0).contains(&probability(i))));
    // Noise only at first, speech later.
    assert!(probability(3) < 0.5, "noise scored {}", probability(3));
    assert!(
        (6..15).filter(|&i| probability(i) > 0.8).count() >= 6,
        "speech was not recognised: {events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_stream_requests_are_refused_before_the_upgrade() {
    let server = TestServer::start(ServerConfig::default()).await;
    assert_eq!(refused(&server.ws("")).await, 400);
    assert_eq!(refused(&server.ws("sample_rate=22050")).await, 400);
    assert_eq!(
        refused(&server.ws("sample_rate=16000&channels=9")).await,
        400
    );
    assert_eq!(refused(&server.ws("sample_rate=16000&typo=1")).await, 400);
    assert_eq!(
        refused(&server.ws("sample_rate=16000&model=magic")).await,
        400
    );

    // The reason is given as JSON.
    let reply = client::get(&server.addr, "/v1/stream?sample_rate=11025")
        .await
        .unwrap();
    assert_eq!(reply.status, 400);
    let body: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(body["error"]["code"], "unsupported_sample_rate");

    // A plain GET with good parameters is told to upgrade.
    let reply = client::get(&server.addr, "/v1/stream?sample_rate=16000")
        .await
        .unwrap();
    assert_eq!(reply.status, 426);
    assert_eq!(
        server
            .metric("quell_rejected_total{reason=\"bad_request\"}")
            .await,
        7.0
    );
    assert_eq!(
        server
            .metric("quell_requests_total{endpoint=\"stream\"}")
            .await,
        0.0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn api_keys_guard_everything_but_the_health_check() {
    let server = TestServer::start(ServerConfig {
        api_keys: vec!["s3cret".into()],
        ..ServerConfig::default()
    })
    .await;

    assert_eq!(
        client::get(&server.addr, "/healthz").await.unwrap().status,
        200
    );
    assert_eq!(refused(&server.ws("sample_rate=16000")).await, 401);
    assert_eq!(
        refused(&server.ws("sample_rate=16000&api_key=wrong")).await,
        401
    );
    let denied = client::get(&server.addr, "/metrics").await.unwrap();
    assert_eq!(denied.status, 401);
    assert_eq!(denied.header("www-authenticate"), Some("Bearer"));
    let upload = client::request(&server.addr, "POST", "/v1/denoise", &[], b"RIFF")
        .await
        .unwrap();
    assert_eq!(upload.status, 401);

    // The key works as a query parameter, a bearer token or a header.
    let mut socket = connect(&server.ws("sample_rate=16000&api_key=s3cret")).await;
    socket.close(None).await.unwrap();
    let bearer = [("Authorization", "Bearer s3cret")];
    let page = client::request(&server.addr, "GET", "/metrics", &bearer, &[])
        .await
        .unwrap();
    assert_eq!(page.status, 200);
    assert_eq!(
        metric(
            &page.text(),
            "quell_rejected_total{reason=\"unauthorized\"}"
        ),
        Some(4.0)
    );
    let header = [("X-Api-Key", "s3cret")];
    let wav = wav::encode(WavSpec::pcm16(16000, 1), &noisy(16000, 5)).unwrap();
    let upload = client::request(&server.addr, "POST", "/v1/denoise", &header, &wav)
        .await
        .unwrap();
    assert_eq!(upload.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streams_beyond_the_limit_are_turned_away() {
    let server = TestServer::start(ServerConfig {
        max_streams: 2,
        ..ServerConfig::default()
    })
    .await;
    let mut first = connect(&server.ws("sample_rate=16000")).await;
    let _second = connect(&server.ws("sample_rate=16000")).await;
    assert_eq!(refused(&server.ws("sample_rate=16000")).await, 503);
    assert_eq!(
        server
            .metric("quell_requests_active{endpoint=\"stream\"}")
            .await,
        2.0
    );
    assert_eq!(
        server
            .metric("quell_rejected_total{reason=\"at_capacity\"}")
            .await,
        1.0
    );

    // A slot is free again once a stream ends.
    first.close(None).await.unwrap();
    while next_or_end(&mut first).await.is_some() {}
    let mut third = None;
    for _ in 0..200 {
        if let Ok((socket, _)) = connect_async(server.ws("sample_rate=16000")).await {
            third = Some(socket);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(third.is_some(), "the slot was never released");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streams_count_for_the_work_that_they_make() {
    let server = TestServer::start(ServerConfig {
        max_streams: 5,
        ..ServerConfig::default()
    })
    .await;
    let echo = server.ws("sample_rate=16000&channels=2&echo=true");
    let _two = connect(&echo).await;
    let _four = connect(&server.ws("sample_rate=16000&channels=2")).await;
    assert_eq!(refused(&echo).await, 503);
    let _five = connect(&server.ws("sample_rate=16000")).await;
    assert_eq!(refused(&server.ws("sample_rate=16000")).await, 503);
}

async fn next_or_end(socket: &mut Socket) -> Option<Message> {
    match timeout(WAIT, socket.next()).await.expect("timed out") {
        Some(Ok(message)) => Some(message),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_streams_and_oversized_messages_are_closed_with_a_reason() {
    let server = TestServer::start(ServerConfig {
        idle_timeout: Duration::from_millis(300),
        max_message_bytes: 4096,
        ..ServerConfig::default()
    })
    .await;

    let mut idle = connect(&server.ws("sample_rate=16000")).await;
    match next(&mut idle).await {
        Message::Close(Some(frame)) => {
            assert_eq!(frame.code, CloseCode::Away);
            assert_eq!(frame.reason.as_str(), "idle timeout");
        }
        other => panic!("expected a close, got {other:?}"),
    }

    let mut greedy = connect(&server.ws("sample_rate=16000")).await;
    greedy.send(Message::binary(vec![0u8; 4096])).await.unwrap();
    assert!(matches!(next(&mut greedy).await, Message::Binary(_)));
    greedy.send(Message::binary(vec![0u8; 8192])).await.unwrap();
    match next(&mut greedy).await {
        Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Size),
        other => panic!("expected a close, got {other:?}"),
    }
    assert_eq!(server.metric("quell_failed_total").await, 2.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_closes_streams_and_ends_the_server() {
    let mut server = TestServer::start(ServerConfig::default()).await;
    let mut socket = connect(&server.ws("sample_rate=16000")).await;
    socket.send(Message::binary(vec![0u8; 320])).await.unwrap();
    assert!(matches!(next(&mut socket).await, Message::Binary(_)));

    server.stop.take().unwrap().send(()).unwrap();
    match next(&mut socket).await {
        Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Away),
        other => panic!("expected a close, got {other:?}"),
    }
    drop(socket);
    timeout(WAIT, &mut server.task)
        .await
        .expect("the server did not stop")
        .unwrap()
        .unwrap();
}

/// What the library produces for a whole recording whose noise is first
/// learned from its opening `prime` seconds.
fn clean_file(spec: WavSpec, samples: &[f32], limit: Option<f32>, prime: f32) -> Vec<u8> {
    let config = Config {
        attenuation_limit_db: limit,
        ..Config::new(spec.sample_rate)
    };
    let channels = spec.channels as usize;
    let mut denoiser = MultiChannelDenoiser::new(config, channels, Alignment::Aligned).unwrap();
    let opening = (prime * 100.0) as usize * denoiser.frame_size() * channels;
    denoiser.prime(&samples[..opening.min(samples.len())]);
    let mut out = Vec::new();
    denoiser.process(samples, &mut out);
    denoiser.finish(&mut out);
    wav::encode(spec, &out).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_uploaded_wav_file_comes_back_cleaned() {
    let server = TestServer::start(ServerConfig::default()).await;

    // 16-bit mono.
    let spec = WavSpec::pcm16(16000, 1);
    let file = wav::encode(spec, &noisy(16000, 6)).unwrap();
    let reply = client::request(&server.addr, "POST", "/v1/denoise", &[], &file)
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("audio/wav"));
    // The recording is shorter than the three seconds the noise is learned
    // from by default, so all of it is used.
    let (_, decoded) = wav::decode(&file).unwrap();
    assert!(
        reply.body == clean_file(spec, &decoded, None, 3.0),
        "reply differs from the library"
    );
    assert_eq!(reply.body.len(), file.len());
    assert!(
        reply.body != clean_file(spec, &decoded, None, 0.0),
        "the opening made no difference"
    );

    // Float stereo with a setting, sent by a client that reads only after
    // it has sent everything.
    let spec = WavSpec::float32(48000, 2);
    let (left, right) = (noisy(48000, 7), noisy(48000, 8));
    let interleaved: Vec<f32> = left
        .iter()
        .zip(&right)
        .flat_map(|(l, r)| [*l, *r])
        .collect();
    let file = wav::encode(spec, &interleaved).unwrap();
    let reply = client::request_then_read(
        &server.addr,
        "POST",
        "/v1/denoise?attenuation_db=12&prime=0.5",
        &[],
        &file,
    )
    .await
    .unwrap();
    assert_eq!(reply.status, 200);
    assert!(
        reply.body == clean_file(spec, &interleaved, Some(12.0), 0.5),
        "reply differs from the library"
    );

    // Telephone audio: 8-bit mu-law comes back as 16-bit PCM.
    let mut ulaw = Vec::new();
    ulaw.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
    ulaw.extend_from_slice(&18u32.to_le_bytes());
    ulaw.extend_from_slice(&7u16.to_le_bytes());
    ulaw.extend_from_slice(&1u16.to_le_bytes());
    ulaw.extend_from_slice(&8000u32.to_le_bytes());
    ulaw.extend_from_slice(&8000u32.to_le_bytes());
    ulaw.extend_from_slice(&1u16.to_le_bytes());
    ulaw.extend_from_slice(&8u16.to_le_bytes());
    ulaw.extend_from_slice(&0u16.to_le_bytes());
    ulaw.extend_from_slice(b"data");
    ulaw.extend_from_slice(&4000u32.to_le_bytes());
    ulaw.extend((0..4000u32).map(|i| (i * 37 % 251) as u8));
    let reply = client::request(&server.addr, "POST", "/v1/denoise", &[], &ulaw)
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    let (spec, samples) = wav::decode(&reply.body).unwrap();
    assert_eq!(spec, WavSpec::pcm16(8000, 1));
    assert_eq!(samples.len(), 4000);

    assert_eq!(
        server
            .metric("quell_requests_total{endpoint=\"batch\"}")
            .await,
        3.0
    );
    assert_eq!(
        server
            .metric("quell_requests_active{endpoint=\"batch\"}")
            .await,
        0.0
    );
    assert_eq!(
        server
            .metric("quell_audio_seconds_total{endpoint=\"batch\"}")
            .await,
        3.5
    );
    assert_eq!(server.metric("quell_failed_total").await, 0.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raw_pcm_can_be_uploaded_with_its_layout_in_the_query() {
    let server = TestServer::start(ServerConfig::default()).await;
    let sent = encode(SampleFormat::S16le, &noisy(8000, 10));
    // Without priming an upload is treated exactly as a live stream is.
    let path = "/v1/denoise?sample_rate=8000&format=s16le&prime=0";
    let reply = client::request(&server.addr, "POST", path, &[], &sent)
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.header("content-type"),
        Some("application/octet-stream")
    );
    let want = reference(
        SampleFormat::S16le,
        8000,
        1,
        Alignment::Aligned,
        |c| c,
        &sent,
    );
    assert_eq!(reply.body.len(), sent.len());
    assert!(reply.body == want, "reply differs from the library");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_upload_is_processed_as_it_arrives() {
    // Four minutes of audio, far more than the reply buffer holds: this
    // only completes if the reply flows while the upload is in progress.
    let server = TestServer::start(ServerConfig {
        batch_buffer_bytes: 256 << 10,
        ..ServerConfig::default()
    })
    .await;
    let mut rng = Rng::new(11);
    let samples = white_noise(&mut rng, 16000 * 240, 0.05);
    let spec = WavSpec::pcm16(16000, 1);
    let file = wav::encode(spec, &samples).unwrap();
    let reply = client::request(&server.addr, "POST", "/v1/denoise", &[], &file)
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    let (_, decoded) = wav::decode(&file).unwrap();
    assert!(
        reply.body == clean_file(spec, &decoded, None, 3.0),
        "reply differs from the library"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_uploads_are_refused_with_a_reason() {
    let server = TestServer::start(ServerConfig {
        max_body_bytes: 100_000,
        idle_timeout: Duration::from_millis(500),
        ..ServerConfig::default()
    })
    .await;
    let post = |path: &'static str, body: Vec<u8>| {
        let addr = server.addr.clone();
        async move {
            let reply = client::request(&addr, "POST", path, &[], &body)
                .await
                .unwrap();
            let json: Value = serde_json::from_slice(&reply.body).unwrap();
            (
                reply.status,
                json["error"]["code"].as_str().unwrap().to_string(),
            )
        }
    };

    assert_eq!(
        post("/v1/denoise", b"this is not audio at all".to_vec()).await,
        (400, "bad_wav".into())
    );
    assert_eq!(
        post("/v1/denoise", Vec::new()).await,
        (400, "bad_wav".into())
    );
    assert_eq!(
        post("/v1/denoise", b"RIFF\x24\0\0\0WAVE".to_vec()).await,
        (400, "bad_wav".into())
    );
    let odd_rate = wav::encode(WavSpec::pcm16(22050, 1), &[0.0; 100]).unwrap();
    assert_eq!(
        post("/v1/denoise", odd_rate).await,
        (400, "unsupported_sample_rate".into())
    );
    let many = wav::encode(WavSpec::pcm16(16000, 12), &[0.0; 120]).unwrap();
    assert_eq!(
        post("/v1/denoise", many).await,
        (400, "bad_channels".into())
    );
    let mut mp3 = wav::encode(WavSpec::pcm16(16000, 1), &[0.0; 100]).unwrap();
    mp3[20] = 0x55;
    assert_eq!(
        post("/v1/denoise", mp3).await,
        (415, "unsupported_wav".into())
    );
    assert_eq!(
        post("/v1/denoise?prime=99", Vec::new()).await,
        (400, "bad_parameter".into())
    );
    assert_eq!(
        post("/v1/denoise?volume=11", Vec::new()).await,
        (400, "unknown_parameter".into())
    );
    assert_eq!(
        post("/v1/denoise?format=s16le", Vec::new()).await,
        (400, "missing_parameter".into())
    );
    let big = wav::encode(WavSpec::pcm16(16000, 1), &vec![0.0; 60_000]).unwrap();
    assert_eq!(post("/v1/denoise", big).await, (413, "too_large".into()));

    // Only POST is allowed.
    assert_eq!(
        client::get(&server.addr, "/v1/denoise")
            .await
            .unwrap()
            .status,
        405
    );
    assert_eq!(
        server
            .metric("quell_requests_active{endpoint=\"batch\"}")
            .await,
        0.0
    );
}

/// Read until the server closes the connection; the bytes it sent first.
async fn read_until_closed(stream: &mut TcpStream) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut received = Vec::new();
    timeout(WAIT, stream.read_to_end(&mut received))
        .await
        .expect("the server kept the connection open")
        .ok();
    received
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unused_and_stalled_connections_are_closed() {
    use tokio::io::AsyncWriteExt;
    let server = TestServer::start(ServerConfig {
        header_timeout: Duration::from_millis(300),
        ..ServerConfig::default()
    })
    .await;

    // Connected, never says a word.
    let mut silent = TcpStream::connect(&server.addr).await.unwrap();
    // Starts a request and never ends it.
    let mut stalled = TcpStream::connect(&server.addr).await.unwrap();
    stalled
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: quell\r\nX-Slow: ")
        .await
        .unwrap();
    // Is answered, then keeps the connection without using it again.
    let mut kept = TcpStream::connect(&server.addr).await.unwrap();
    kept.write_all(b"GET /healthz HTTP/1.1\r\nHost: quell\r\n\r\n")
        .await
        .unwrap();

    assert!(read_until_closed(&mut silent).await.is_empty());
    let reply = String::from_utf8_lossy(&read_until_closed(&mut stalled).await).into_owned();
    assert!(
        !reply.contains("200 OK"),
        "half a request was answered: {reply}"
    );
    let reply = String::from_utf8_lossy(&read_until_closed(&mut kept).await).into_owned();
    assert!(reply.starts_with("HTTP/1.1 200 OK"), "{reply}");

    // A stream is not a request waiting to be sent: it stays, however
    // slowly it is used.
    let mut socket = connect(&server.ws("sample_rate=16000")).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    socket.send(Message::binary(vec![0u8; 320])).await.unwrap();
    assert!(matches!(next(&mut socket).await, Message::Binary(_)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connections_beyond_the_limit_wait_for_room() {
    let server = TestServer::start(ServerConfig {
        max_connections: 2,
        ..ServerConfig::default()
    })
    .await;
    // A stream does not take up room once it is established.
    let _stream = connect(&server.ws("sample_rate=16000")).await;
    let first = TcpStream::connect(&server.addr).await.unwrap();
    let _second = TcpStream::connect(&server.addr).await.unwrap();

    let addr = server.addr.clone();
    let mut third = tokio::spawn(async move { client::get(&addr, "/healthz").await });
    assert!(
        timeout(Duration::from_millis(400), &mut third)
            .await
            .is_err(),
        "a connection beyond the limit was served"
    );
    drop(first);
    // Room was made: the wait is over at once, not when something times out.
    let reply = timeout(Duration::from_secs(2), third)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reply.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_lets_an_upload_in_flight_finish() {
    use tokio::io::AsyncWriteExt;
    let mut server = TestServer::start(ServerConfig::default()).await;
    let file = wav::encode(WavSpec::pcm16(16000, 1), &noisy(16000, 3)).unwrap();
    let (start, rest) = file.split_at(file.len() / 2);

    let mut upload = TcpStream::connect(&server.addr).await.unwrap();
    let head = format!(
        "POST /v1/denoise HTTP/1.1\r\nHost: quell\r\nContent-Length: {}\r\n\r\n",
        file.len()
    );
    upload.write_all(head.as_bytes()).await.unwrap();
    upload.write_all(start).await.unwrap();
    upload.flush().await.unwrap();
    // The server has the request once it shows up as active.
    for _ in 0..200 {
        if server
            .metric("quell_requests_active{endpoint=\"batch\"}")
            .await
            == 1.0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    server.stop.take().unwrap().send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !server.task.is_finished(),
        "the server left an upload behind"
    );
    assert!(
        TcpStream::connect(&server.addr).await.is_err(),
        "a server that is shutting down still accepts connections"
    );

    upload.write_all(rest).await.unwrap();
    let reply = read_until_closed(&mut upload).await;
    let text = String::from_utf8_lossy(&reply);
    assert!(text.starts_with("HTTP/1.1 200 OK"), "{text:.80}");
    assert!(reply.ends_with(b"0\r\n\r\n"), "the reply was cut short");
    assert!(reply.len() > file.len(), "the reply is too short");
    timeout(WAIT, &mut server.task)
        .await
        .expect("the server did not stop")
        .unwrap()
        .unwrap();
}

/// Waits until `series` of the metrics page reads `value`.
async fn settles(server: &TestServer, series: &str, value: f64) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let now = server.metric(series).await;
        if now == value {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{series} stays at {now}, expected {value}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_info_page_needs_the_key_and_wrong_methods_are_answered_in_json() {
    let server = TestServer::start(ServerConfig {
        api_keys: vec!["s3cret".into()],
        ..ServerConfig::default()
    })
    .await;
    for path in ["/", "/v1/info"] {
        assert_eq!(
            client::get(&server.addr, path).await.unwrap().status,
            401,
            "{path}"
        );
        let with_key = format!("{path}?api_key=s3cret");
        let page = client::get(&server.addr, &with_key).await.unwrap();
        assert_eq!(page.status, 200, "{path}");
        let info: Value = serde_json::from_slice(&page.body).unwrap();
        assert_eq!(info["auth_required"], true);
    }
    let wrong = client::request(&server.addr, "DELETE", "/healthz", &[], b"")
        .await
        .unwrap();
    assert_eq!(wrong.status, 405);
    let error: Value = serde_json::from_slice(&wrong.body).unwrap();
    assert_eq!(error["error"]["code"], "method_not_allowed");
}

/// The times of the speech-probability events of a stream fed in messages
/// of `message_ms`.
async fn vad_times(server: &TestServer, message_ms: usize, messages: usize) -> Vec<f64> {
    let mut socket = connect(&server.ws("sample_rate=16000&vad=100")).await;
    let audio = encode(SampleFormat::S16le, &noisy(16000, 3));
    let bytes = message_ms * 32;
    for message in audio.chunks(bytes).take(messages) {
        assert_eq!(message.len(), bytes, "the test signal is too short");
        socket
            .send(Message::binary(message.to_vec()))
            .await
            .unwrap();
    }
    socket
        .send(Message::text(r#"{"type":"finish"}"#))
        .await
        .unwrap();
    let mut times = Vec::new();
    loop {
        match next(&mut socket).await {
            Message::Text(text) => {
                let event: Value = serde_json::from_str(text.as_str()).unwrap();
                if event["type"] == "vad" {
                    let probability = event["speech_probability"].as_f64().unwrap();
                    assert!((0.0..=1.0).contains(&probability));
                    times.push(event["time"].as_f64().unwrap());
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    times
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn speech_probability_events_keep_their_schedule_whatever_the_message_size() {
    let server = TestServer::start(ServerConfig::default()).await;
    // 700 ms of audio: seven events are due, however it is cut up.
    let expected = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7];
    for (message_ms, messages) in [(10, 70), (70, 10), (35, 20), (700, 1)] {
        assert_eq!(
            vad_times(&server, message_ms, messages).await,
            expected,
            "messages of {message_ms} ms"
        );
    }
}

/// A raw connection that uploads `megabytes` of 16 kHz audio as fast as the
/// server takes it and never reads a byte of the reply.
async fn upload_without_reading(addr: &str, megabytes: usize) -> TcpStream {
    use tokio::io::AsyncWriteExt;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let length = megabytes << 20;
    let head = format!(
        "POST /v1/denoise?sample_rate=16000&prime=0 HTTP/1.1\r\nHost: {addr}\r\n\
         Content-Length: {length}\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let block = vec![0x11u8; 1 << 16];
    let mut left = length;
    // The server stops taking the upload once its reply has nowhere to go.
    while left > 0 {
        match timeout(
            Duration::from_millis(300),
            stream.write(&block[..left.min(1 << 16)]),
        )
        .await
        {
            Ok(Ok(n)) if n > 0 => left -= n,
            _ => break,
        }
    }
    stream
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_client_that_does_not_read_loses_its_place_and_its_connection() {
    use tokio::io::AsyncReadExt;
    let server = TestServer::start(ServerConfig {
        max_batch: 1,
        batch_buffer_bytes: 64 << 10,
        idle_timeout: Duration::from_millis(400),
        ..ServerConfig::default()
    })
    .await;
    let mut stalled = upload_without_reading(&server.addr, 48).await;
    // The only place for a batch request is free again without the client
    // having done anything, and the request counts as failed.
    settles(&server, "quell_requests_active{endpoint=\"batch\"}", 0.0).await;
    assert_eq!(server.metric("quell_failed_total").await, 1.0);

    // What the client finds when it finally reads is a reply that was cut
    // off, not one that looks complete.
    let mut reply = Vec::new();
    let _ = timeout(WAIT, stalled.read_to_end(&mut reply))
        .await
        .expect("the connection was left open");
    // Some systems throw away what was not read when a connection is reset.
    assert!(
        reply.is_empty() != reply.starts_with(b"HTTP/1.1 200"),
        "{:?}",
        &reply[..reply.len().min(40)]
    );
    assert!(
        !reply.ends_with(b"0\r\n\r\n"),
        "the reply ends as if it were complete"
    );

    // A small reply that fits the buffer and is never read does not keep
    // its connection either.
    let mut small = upload_without_reading(&server.addr, 0).await;
    {
        use tokio::io::AsyncWriteExt;
        // Not reading, and nothing more to send: the connection just sits.
        small.flush().await.unwrap();
    }
    let file = wav::encode(WavSpec::pcm16(16000, 1), &noisy(16000, 5)).unwrap();
    let reply = client::request(&server.addr, "POST", "/v1/denoise", &[], &file)
        .await
        .unwrap();
    assert_eq!(reply.status, 200, "the place was not given back");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pings_from_a_client_that_never_reads_do_not_pile_up() {
    let server = TestServer::start(ServerConfig {
        max_message_bytes: 16 << 10,
        idle_timeout: Duration::from_millis(400),
        ..ServerConfig::default()
    })
    .await;
    let (socket, _) = connect_async(server.ws("sample_rate=16000")).await.unwrap();
    let (mut sink, _unread) = socket.split();
    let flood = tokio::spawn(async move {
        let payload = vec![7u8; 120];
        // Every ping asks for an answer of the same size.
        while sink
            .send(Message::Ping(payload.clone().into()))
            .await
            .is_ok()
        {}
    });
    // The server gives the stream up although the client is still there.
    settles(&server, "quell_requests_active{endpoint=\"stream\"}", 0.0).await;
    flood.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upload_that_trickles_in_is_ended_by_the_overall_time_limit() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = TestServer::start(ServerConfig {
        idle_timeout: Duration::from_secs(5),
        batch_timeout: Duration::from_millis(700),
        ..ServerConfig::default()
    })
    .await;
    let mut stream = TcpStream::connect(&server.addr).await.unwrap();
    let head = format!(
        "POST /v1/denoise?sample_rate=16000 HTTP/1.1\r\nHost: {}\r\n\
         Content-Length: 1000000\r\n\r\n",
        server.addr
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let (mut reader, mut writer) = stream.into_split();
    // Never silent for long, and never getting anywhere.
    let trickle = tokio::spawn(async move {
        while writer.write_all(&[0u8; 64]).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    let started = std::time::Instant::now();
    let mut reply = Vec::new();
    let _ = timeout(WAIT, reader.read_to_end(&mut reply))
        .await
        .expect("the upload was allowed to go on");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "ended only by the idle timeout"
    );
    assert!(
        !reply.ends_with(b"0\r\n\r\n"),
        "the reply ends as if it were complete"
    );
    settles(&server, "quell_requests_active{endpoint=\"batch\"}", 0.0).await;
    trickle.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_shorter_than_its_header_says_gets_a_reply_that_is_cut_off() {
    let server = TestServer::start(ServerConfig::default()).await;
    let samples = noisy(16000, 9);
    let whole = wav::encode(WavSpec::pcm16(16000, 1), &samples).unwrap();
    let sound = client::request(&server.addr, "POST", "/v1/denoise", &[], &whole)
        .await
        .unwrap();
    assert_eq!(sound.status, 200);
    assert_eq!(sound.body.len(), whole.len());

    // The same file, cut in the middle of its audio.
    let cut = &whole[..whole.len() / 2];
    let reply = client::request(&server.addr, "POST", "/v1/denoise", &[], cut).await;
    assert!(
        reply.is_err(),
        "a reply whose header promises too much looked complete"
    );
    assert_eq!(server.metric("quell_failed_total").await, 1.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_reply_to_an_upload_starts_before_the_upload_has_ended() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = TestServer::start(ServerConfig::default()).await;
    let audio = encode(SampleFormat::S16le, &noisy(16000, 21));
    let mut stream = TcpStream::connect(&server.addr).await.unwrap();
    let head = format!(
        "POST /v1/denoise?sample_rate=16000&prime=0 HTTP/1.1\r\nHost: {}\r\n\
         Connection: close\r\nContent-Length: {}\r\n\r\n",
        server.addr,
        audio.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let (first, second) = audio.split_at(audio.len() / 2);
    stream.write_all(first).await.unwrap();

    // With half of the upload still to come, most of the first half is back.
    let mut reply = Vec::new();
    let mut buffer = [0u8; 8192];
    while reply.len() < first.len() * 3 / 4 {
        let n = timeout(WAIT, stream.read(&mut buffer))
            .await
            .expect("nothing came back before the upload ended")
            .unwrap();
        assert!(n > 0, "the server closed the connection");
        reply.extend_from_slice(&buffer[..n]);
    }
    stream.write_all(second).await.unwrap();
    timeout(WAIT, stream.read_to_end(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert!(reply.ends_with(b"0\r\n\r\n"), "the reply was not completed");
}
