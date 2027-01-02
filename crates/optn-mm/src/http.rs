// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Minimal blocking HTTP/1.1 JSON client over `std::net`.
//!
//! A market maker runs next to its server, where plain HTTP is enough. A solver
//! can run anywhere, so `https://` works too.

use rustls::crypto::{ring, CryptoProvider};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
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

/// `http://host:port` or `https://host:port`, split once.
#[derive(Clone, Debug)]
pub struct Endpoint {
    host: String,
    port: u16,
    tls: Option<Arc<ClientConfig>>,
}

/// `ring` has no post-quantum key exchange, which rustls discourages. What goes
/// over these connections is public anyway: orders and signed transactions.
#[allow(deprecated)]
fn crypto() -> CryptoProvider {
    ring::default_provider()
}

/// Fills `bytes` with randomness that is good enough for a key.
pub fn randomize(bytes: &mut [u8]) -> Result<(), HttpError> {
    let filled = crypto().secure_random.fill(bytes);
    filled.map_err(|_| err("the system has no randomness"))
}

/// It knows the certificate authorities that browsers know.
fn tls() -> Arc<ClientConfig> {
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config = ClientConfig::builder_with_provider(Arc::new(crypto()))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

impl Endpoint {
    pub fn parse(base_url: &str) -> Result<Endpoint, HttpError> {
        let (rest, usual_port, tls) = match base_url.split_once("://") {
            Some(("http", rest)) => (rest, 80, None),
            Some(("https", rest)) => (rest, 443, Some(tls())),
            _ => return Err(err("the base URL begins with http:// or https://")),
        };
        let authority = rest.trim_end_matches('/');
        if authority.contains('/') {
            return Err(err("the base URL must not contain a path"));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().map_err(|_| err("bad port"))?),
            None => (authority, usual_port),
        };
        if host.is_empty() {
            return Err(err("missing host"));
        }
        Ok(Endpoint {
            host: host.to_string(),
            port,
            tls,
        })
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<Response, HttpError> {
        let stream = self.connect()?;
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
        let message = [head.as_bytes(), body].concat();
        let Some(tls) = &self.tls else {
            return exchange(stream, &message);
        };
        let name = ServerName::try_from(self.host.clone()).map_err(|e| err(e.to_string()))?;
        let connection = ClientConnection::new(tls.clone(), name);
        let connection = connection.map_err(|e| err(format!("TLS: {e}")))?;
        exchange(StreamOwned::new(connection, stream), &message)
    }

    /// A host can have several addresses, and not all of them can be reached from everywhere.
    fn connect(&self) -> Result<TcpStream, HttpError> {
        let addresses = (self.host.as_str(), self.port).to_socket_addrs();
        let addresses = addresses.map_err(|e| err(format!("resolve {}: {e}", self.host)))?;
        let mut failure = err("no address");
        for address in addresses {
            match TcpStream::connect_timeout(&address, Duration::from_secs(10)) {
                Ok(stream) => return Ok(stream),
                Err(e) => failure = err(format!("connect: {e}")),
            }
        }
        Err(failure)
    }
}

fn exchange(mut stream: impl Read + Write, message: &[u8]) -> Result<Response, HttpError> {
    let sent = stream.write_all(message).and_then(|()| stream.flush());
    sent.map_err(|e| err(format!("write: {e}")))?;
    read_response(BufReader::new(stream))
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
        let secure = Endpoint::parse("https://server").unwrap();
        assert!(secure.port == 443 && secure.tls.is_some() && e.tls.is_none());
        assert_eq!(Endpoint::parse("https://x:8443/").unwrap().port, 8443);
        assert!(Endpoint::parse("ftp://x").is_err() && Endpoint::parse("server").is_err());
        assert!(Endpoint::parse("http://x:1/api").is_err());
    }
}
