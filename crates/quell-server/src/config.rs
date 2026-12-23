//! Server settings.

use std::time::Duration;

/// How many streams one core should be given, whatever the model. With AVX2
/// it is busy with that many single channels at 48 kHz, and has room to spare
/// at lower rates. Narrower registers get through about half as many.
pub fn streams_per_thread() -> usize {
    match quell::simd_backend() {
        "avx512" | "avx2" => 200,
        _ => 100,
    }
}

/// Limits and behaviour of a server. Every field has a default suited to a
/// small machine; see `quelld --help` for the matching flags.
#[derive(Clone)]
pub struct ServerConfig {
    /// The model that requests get which do not ask for one.
    pub model: quell::Model,
    /// Most connections that are sending or being answered an ordinary
    /// request at once; further ones wait to be accepted. A connection that
    /// has become a stream no longer counts.
    pub max_connections: usize,
    /// Most WebSocket streams served at once; further ones get a 503. A
    /// stream of several channels counts once for each, and one with echo
    /// cancellation twice for each microphone. The default is
    /// [`streams_per_thread`] for every core: more than a machine can carry
    /// would all be late together.
    pub max_streams: usize,
    /// Most batch requests processed at once; further ones get a 503.
    pub max_batch: usize,
    /// Most channels in one stream or file.
    pub max_channels: usize,
    /// Largest WebSocket message accepted, in bytes.
    pub max_message_bytes: usize,
    /// Largest batch upload accepted, in bytes.
    pub max_body_bytes: u64,
    /// Processed audio that may wait in memory for a batch client that has
    /// not read it yet, in bytes per request.
    pub batch_buffer_bytes: usize,
    /// A stream or upload that is silent on the wire this long is closed,
    /// as is a client that does not read for this long.
    pub idle_timeout: Duration,
    /// Longest a batch request may take from its first byte to the last of
    /// its reply. Without it, an upload that trickles in just fast enough
    /// never to be idle would hold its place for ever.
    pub batch_timeout: Duration,
    /// Time a client has to send the head of a request, which is also how
    /// long an unused connection is kept open.
    pub header_timeout: Duration,
    /// Keys that grant access; when empty, no key is needed.
    pub api_keys: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            model: quell::Model::default(),
            max_connections: 1024,
            max_streams: streams_per_thread()
                * std::thread::available_parallelism().map_or(1, |n| n.get()),
            max_batch: 8,
            max_channels: 8,
            max_message_bytes: 1 << 20,
            max_body_bytes: 1 << 30,
            batch_buffer_bytes: 32 << 20,
            idle_timeout: Duration::from_secs(30),
            batch_timeout: Duration::from_secs(600),
            header_timeout: Duration::from_secs(10),
            api_keys: Vec::new(),
        }
    }
}

impl std::fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Keys are secrets: show how many there are, never what they are.
        f.debug_struct("ServerConfig")
            .field("model", &self.model)
            .field("max_connections", &self.max_connections)
            .field("max_streams", &self.max_streams)
            .field("max_batch", &self.max_batch)
            .field("max_channels", &self.max_channels)
            .field("max_message_bytes", &self.max_message_bytes)
            .field("max_body_bytes", &self.max_body_bytes)
            .field("batch_buffer_bytes", &self.batch_buffer_bytes)
            .field("idle_timeout", &self.idle_timeout)
            .field("batch_timeout", &self.batch_timeout)
            .field("header_timeout", &self.header_timeout)
            .field(
                "api_keys",
                &format_args!("<{} hidden>", self.api_keys.len()),
            )
            .finish()
    }
}

/// Compare two strings in time that depends only on their lengths.
fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl ServerConfig {
    /// Whether `key` grants access. Without configured keys, anything does.
    pub fn accepts(&self, key: Option<&str>) -> bool {
        if self.api_keys.is_empty() {
            return true;
        }
        match key {
            // Check against every key so the time does not reveal which
            // one, if any, came close.
            Some(key) => self
                .api_keys
                .iter()
                .fold(false, |ok, known| ok | constant_time_eq(key, known)),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_checked_only_when_configured() {
        let open = ServerConfig::default();
        assert!(open.accepts(None));
        assert!(open.accepts(Some("anything")));

        let locked = ServerConfig {
            api_keys: vec!["alpha".into(), "bravo-2".into()],
            ..ServerConfig::default()
        };
        assert!(!locked.accepts(None));
        assert!(!locked.accepts(Some("")));
        assert!(!locked.accepts(Some("alph")));
        assert!(!locked.accepts(Some("alphaa")));
        assert!(locked.accepts(Some("alpha")));
        assert!(locked.accepts(Some("bravo-2")));
    }

    #[test]
    fn keys_never_show_up_in_debug_output() {
        let config = ServerConfig {
            api_keys: vec!["top-secret-key".into()],
            ..ServerConfig::default()
        };
        let text = format!("{config:?}");
        assert!(!text.contains("top-secret-key"));
        assert!(text.contains("<1 hidden>"));
    }
}
