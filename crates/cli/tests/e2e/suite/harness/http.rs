//! Minimal std-only HTTP/1.1 plumbing shared by the replay proxy (server side)
//! and the tests (client side). Keeps the e2e suite free of extra deps; one
//! request per connection (`Connection: close`), Content-Length or chunked bodies.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

#[derive(Debug, Default, Clone)]
pub struct Message {
    /// Request: `METHOD URI`; response: status code as text.
    pub start: Vec<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Message {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn status(&self) -> u16 {
        self.start.get(1).and_then(|s| s.parse().ok()).unwrap_or(0)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Reads one HTTP/1.1 message. `until_eof` reads close-delimited bodies
/// (responses without length); requests never use it.
pub fn read_message<R: Read>(r: R, until_eof: bool) -> io::Result<Message> {
    let mut r = BufReader::new(r);
    let mut line = String::new();
    r.read_line(&mut line)?;
    if line.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "empty message",
        ));
    }
    let start = line.trim_end().splitn(3, ' ').map(str::to_owned).collect();
    let mut msg = Message {
        start,
        ..Default::default()
    };
    loop {
        line.clear();
        r.read_line(&mut line)?;
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            msg.headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
    let chunked = msg
        .header("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    if chunked {
        loop {
            line.clear();
            r.read_line(&mut line)?;
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("chunk size {line:?}: {e}"),
                    )
                })?;
            if size == 0 {
                // trailers
                loop {
                    line.clear();
                    if r.read_line(&mut line)? == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                break;
            }
            let mut chunk = vec![0; size];
            r.read_exact(&mut chunk)?;
            msg.body.extend_from_slice(&chunk);
            line.clear();
            r.read_line(&mut line)?;
        }
    } else if let Some(len) = msg
        .header("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        msg.body.resize(len, 0);
        r.read_exact(&mut msg.body)?;
    } else if until_eof {
        r.read_to_end(&mut msg.body)?;
    }
    Ok(msg)
}

/// Sends one request over `stream` and reads the response.
pub fn roundtrip<S: Read + Write>(
    mut stream: S,
    method: &str,
    host: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<Message> {
    let mut req = format!(
        "{method} {uri} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    read_message(stream, true)
}

/// `http://host:port/path` request over TCP.
pub fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<Message> {
    let rest = url.strip_prefix("http://").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not an http URL: {url}"),
        )
    })?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let stream = TcpStream::connect(host)?;
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    roundtrip(stream, method, host, path, headers, body)
}

pub fn post_json(
    url: &str,
    headers: &[(&str, &str)],
    body: &serde_json::Value,
) -> io::Result<Message> {
    let mut h = vec![("Content-Type", "application/json")];
    h.extend_from_slice(headers);
    request("POST", url, &h, body.to_string().as_bytes())
}

pub fn get(url: &str) -> io::Result<Message> {
    request("GET", url, &[], b"")
}

/// GET over a unix socket (`server.Listen("unix://…")` in Go).
#[cfg(unix)]
pub fn get_unix(socket: &std::path::Path, path: &str) -> io::Result<Message> {
    let stream = std::os::unix::net::UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    roundtrip(stream, "GET", "localhost", path, &[], b"")
}

pub fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_length_request() {
        let raw = b"POST /v1/x?a=b HTTP/1.1\r\nHost: h\r\nContent-Length: 2\r\nX-Cagent-Forward: f\r\n\r\n{}";
        let m = read_message(&raw[..], false).unwrap();
        assert_eq!(m.start, ["POST", "/v1/x?a=b", "HTTP/1.1"]);
        assert_eq!(m.header("x-cagent-forward"), Some("f"));
        assert_eq!(m.body, b"{}");
    }

    #[test]
    fn parses_chunked_body() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;ext=1\r\nde\r\n0\r\n\r\n";
        let m = read_message(&raw[..], true).unwrap();
        assert_eq!(m.status(), 200);
        assert_eq!(m.body, b"abcde");
    }

    #[test]
    fn close_delimited_body() {
        let m = read_message(&b"HTTP/1.1 500 X\r\n\r\nboom"[..], true).unwrap();
        assert_eq!((m.status(), m.text().as_str()), (500, "boom"));
    }

    #[test]
    fn bad_chunk_size_is_an_error() {
        assert!(read_message(
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"[..],
            true
        )
        .is_err());
    }

    #[test]
    fn empty_stream_is_eof() {
        assert_eq!(
            read_message(&b""[..], true).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
