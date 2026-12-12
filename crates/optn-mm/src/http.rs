//! Minimal blocking HTTP/1.1 JSON client over `std::net`.
//!
//! The bot is meant to run next to the OPTN Hedge server (same host or
//! private network), so plain HTTP is enough and no TLS stack is pulled in.
//! Put a TLS proxy in front if the bot must reach a remote server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

#[derive(Debug)]
pub struct HttpError(pub String);

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HttpError {}

fn err(message: impl Into<String>) -> HttpError {
    HttpError(message.into())
}

/// Largest response body accepted (the order book and contract list are the big ones).
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// `http://host:port` base URL, split once.
#[derive(Clone, Debug)]
pub struct Endpoint {
    host: String,
    port: u16,
}

impl Endpoint {
    pub fn parse(base_url: &str) -> Result<Endpoint, HttpError> {
        let rest = base_url.strip_prefix("http://").ok_or_else(|| {
            err("only http:// URLs are supported (run the bot next to the server)")
        })?;
        let authority = rest.trim_end_matches('/');
        if authority.contains('/') {
            return Err(err("the base URL must not contain a path"));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().map_err(|_| err("bad port"))?),
            None => (authority, 80),
        };
        if host.is_empty() {
            return Err(err("missing host"));
        }
        Ok(Endpoint {
            host: host.to_string(),
            port,
        })
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<Response, HttpError> {
        let addr = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|e| err(format!("resolve {}: {e}", self.host)))?
            .next()
            .ok_or_else(|| err("no address"))?;
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(10))
            .map_err(|e| err(format!("connect: {e}")))?;
        stream.set_read_timeout(Some(Duration::from_secs(60))).ok();
        stream.set_write_timeout(Some(Duration::from_secs(30))).ok();
        let body = body.unwrap_or(&[]);
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nUser-Agent: optn-mm\r\nAccept: application/json\r\nConnection: close\r\n",
            self.host, self.port
        );
        if !body.is_empty() || method == "POST" || method == "DELETE" {
            head.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            ));
        }
        head.push_str("\r\n");
        stream
            .write_all(head.as_bytes())
            .map_err(|e| err(format!("write: {e}")))?;
        stream
            .write_all(body)
            .map_err(|e| err(format!("write: {e}")))?;
        read_response(BufReader::new(stream))
    }
}

pub(crate) fn read_response<R: BufRead>(mut reader: R) -> Result<Response, HttpError> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| err(format!("read: {e}")))?;
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| err(format!("bad status line {line:?}")))?;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| err(format!("read: {e}")))?;
        if n == 0 {
            return Err(err("connection closed in headers"));
        }
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "content-length" {
                content_length = Some(value.parse().map_err(|_| err("bad content-length"))?);
            } else if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            line.clear();
            reader
                .read_line(&mut line)
                .map_err(|e| err(format!("read: {e}")))?;
            let size_hex = line.trim().split(';').next().unwrap_or("");
            let size = usize::from_str_radix(size_hex, 16).map_err(|_| err("bad chunk size"))?;
            if size == 0 {
                break;
            }
            if body.len() + size > MAX_BODY_BYTES {
                return Err(err("response too large"));
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader
                .read_exact(&mut body[start..])
                .map_err(|e| err(format!("read: {e}")))?;
            line.clear();
            reader
                .read_line(&mut line)
                .map_err(|e| err(format!("read: {e}")))?;
        }
    } else if let Some(len) = content_length {
        if len > MAX_BODY_BYTES {
            return Err(err("response too large"));
        }
        body.resize(len, 0);
        reader
            .read_exact(&mut body)
            .map_err(|e| err(format!("read: {e}")))?;
    } else {
        reader
            .take(MAX_BODY_BYTES as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|e| err(format!("read: {e}")))?;
        if body.len() > MAX_BODY_BYTES {
            return Err(err("response too large"));
        }
    }
    Ok(Response { status, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_length_and_chunked_bodies() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        let r = read_response(&raw[..]).unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"{}"[..]));

        let raw = b"HTTP/1.1 429 Too Many\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n";
        let r = read_response(&raw[..]).unwrap();
        assert_eq!((r.status, r.body.as_slice()), (429, &b"{\"a\":1}"[..]));
    }

    #[test]
    fn parses_base_urls() {
        let e = Endpoint::parse("http://127.0.0.1:18090/").unwrap();
        assert_eq!((e.host.as_str(), e.port), ("127.0.0.1", 18090));
        assert_eq!(Endpoint::parse("http://server").unwrap().port, 80);
        assert!(Endpoint::parse("https://x").is_err());
        assert!(Endpoint::parse("http://x:1/api").is_err());
    }
}
