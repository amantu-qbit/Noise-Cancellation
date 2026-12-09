//! A minimal HTTP/1.1 client: enough to probe a server's health and
//! metrics and to upload a recording, as the load tester and the tests do.
//! It opens one connection per request and understands plain and chunked
//! bodies; it is not a general-purpose client.

use std::io;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// A complete HTTP response.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    /// Status code.
    pub status: u16,
    /// Header names (lower case) and values, in order.
    pub headers: Vec<(String, String)>,
    /// Decoded body.
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Value of a header, by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The body as text.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn head(method: &str, host: &str, path: &str, headers: &[(&str, &str)], length: usize) -> Vec<u8> {
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    if length > 0 || method != "GET" {
        head.push_str(&format!("Content-Length: {length}\r\n"));
    }
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    head.into_bytes()
}

/// Parse a response that was read until the server closed the connection.
fn parse(raw: &[u8]) -> io::Result<HttpResponse> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| invalid("no end of headers"))?;
    let text = std::str::from_utf8(&raw[..split]).map_err(|_| invalid("headers are not text"))?;
    let mut lines = text.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| invalid("bad status line"))?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    let find = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let rest = &raw[split + 4..];

    let body = if find("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        let mut body = Vec::new();
        let mut at = 0;
        loop {
            let line_end = rest[at..]
                .windows(2)
                .position(|w| w == b"\r\n")
                .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
            let size_text = std::str::from_utf8(&rest[at..at + line_end])
                .map_err(|_| invalid("bad chunk size"))?;
            let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| invalid("bad chunk size"))?;
            at += line_end + 2;
            if size == 0 {
                break body;
            }
            if rest.len() < at + size + 2 {
                // The server stopped in the middle of the body.
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            body.extend_from_slice(&rest[at..at + size]);
            at += size + 2;
        }
    } else if let Some(length) = find("content-length").and_then(|v| v.parse::<usize>().ok()) {
        if rest.len() < length {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        rest[..length].to_vec()
    } else {
        rest.to_vec()
    };
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

/// Send a request to `addr` (`host:port`) and read the whole response.
/// The response is read while the body is still being sent, so a server
/// that answers as it receives never stalls.
pub async fn request(
    addr: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<HttpResponse> {
    let stream = TcpStream::connect(addr).await?;
    let _ = stream.set_nodelay(true);
    let (mut reader, mut writer) = stream.into_split();
    let head = head(method, addr, path, headers, body.len());
    let send = async {
        writer.write_all(&head).await?;
        writer.write_all(body).await?;
        writer.flush().await
    };
    let receive = async {
        let mut raw = Vec::new();
        reader.read_to_end(&mut raw).await?;
        io::Result::Ok(raw)
    };
    let (sent, raw) = tokio::join!(send, receive);
    let raw = raw?;
    // A server may answer and close before it has read the whole body, for
    // example to refuse it; the answer then matters more than the failed write.
    match parse(&raw) {
        Ok(response) => Ok(response),
        Err(error) => Err(sent.err().unwrap_or(error)),
    }
}

/// Like [`request`], but sends the whole body before reading anything, as
/// simple clients do.
pub async fn request_then_read(
    addr: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<HttpResponse> {
    let mut stream = TcpStream::connect(addr).await?;
    stream
        .write_all(&head(method, addr, path, headers, body.len()))
        .await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    parse(&raw)
}

/// `GET` a path.
pub async fn get(addr: &str, path: &str) -> io::Result<HttpResponse> {
    request(addr, "GET", path, &[], &[]).await
}

/// Read one sample of a metric from the Prometheus text format: the value
/// of the first line that starts with `series`, such as
/// `quell_audio_seconds_total{endpoint="stream"}`.
pub fn metric(text: &str, series: &str) -> Option<f64> {
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| line.strip_prefix(series))
        .and_then(|rest| rest.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_chunked_responses() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX-Thing: a b\r\n\r\nhello";
        let r = parse(plain).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.header("x-thing"), Some("a b"));
        assert_eq!(r.text(), "hello");

        let chunked = b"HTTP/1.1 201 Created\r\ntransfer-encoding: chunked\r\n\r\n3\r\nabc\r\n10\r\n0123456789abcdef\r\n0\r\n\r\n";
        let r = parse(chunked).unwrap();
        assert_eq!(r.status, 201);
        assert_eq!(r.text(), "abc0123456789abcdef");

        // Cut off before the final chunk: an error, not a short body.
        let cut = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\nabc\r\n";
        assert_eq!(parse(cut).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        let cut = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n8\r\nabc";
        assert_eq!(parse(cut).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);

        let close = b"HTTP/1.0 404 Not Found\r\n\r\ngone";
        let r = parse(close).unwrap();
        assert_eq!((r.status, r.text().as_str()), (404, "gone"));
        assert!(parse(b"nonsense").is_err());
    }

    #[test]
    fn reads_metric_samples() {
        let text = "# HELP a b\n# TYPE a counter\na{x=\"1\"} 3.5\na{x=\"2\"} 7\nplain 12\n";
        assert_eq!(metric(text, "a{x=\"2\"}"), Some(7.0));
        assert_eq!(metric(text, "a{x=\"1\"}"), Some(3.5));
        assert_eq!(metric(text, "plain"), Some(12.0));
        assert_eq!(metric(text, "missing"), None);
    }
}
