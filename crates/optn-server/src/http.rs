// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Outgoing HTTP: oracle relays, exchanges and JSON-RPC nodes. And the TLS of
//! every other connection to the outside.

use base64::Engine;
use optn_core::{Error, Result};
use std::sync::Arc;
use std::time::Duration;
use tokio_rustls::rustls::crypto::{ring, CryptoProvider};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;
use ureq::tls::{TlsConfig, TlsProvider};

const TIMEOUT: Duration = Duration::from_secs(5);
/// A page of 500 signed prices is about 200 kB.
const MAX_BODY_BYTES: u64 = 4 * 1024 * 1024;

/// `ring` has no post-quantum key exchange, which rustls discourages. What goes
/// over these connections is public anyway: prices and chain data. The
/// alternative builds a large C library.
#[allow(deprecated)]
fn tls_provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

/// For connections that are not HTTP. It knows the certificate authorities that browsers know.
pub fn tls_connector() -> TlsConnector {
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config = ClientConfig::builder_with_provider(tls_provider())
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

#[cfg(test)]
pub type FakeHttp = Arc<dyn Fn(&str, Option<&str>) -> Result<String> + Send + Sync>;

#[derive(Clone)]
pub enum Http {
    Real(ureq::Agent),
    #[cfg(test)]
    Fake(FakeHttp),
}

/// The host in an address, with its port. Errors name only that: the rest of an
/// address can hold a login or the key to an account, and anybody can read the
/// errors of a server in its health route.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.rsplit('@').next().unwrap_or(host)
}

impl Http {
    pub fn new() -> Http {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(tls_provider())
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(TIMEOUT))
            .user_agent("optn-hedge")
            .build();
        Http::Real(config.into())
    }

    /// Fetches `url`, with a POST when there is a JSON body. An answer that is
    /// not 2xx is an error.
    pub async fn fetch(&self, url: String, json_body: Option<String>) -> Result<String> {
        self.blocking(move |http| http.fetch_blocking(&url, json_body.as_deref(), None))
            .await
    }

    /// Posts a JSON body to a server that asks for a login.
    pub async fn post_as(&self, url: String, body: String, login: String) -> Result<String> {
        self.blocking(move |http| http.fetch_blocking(&url, Some(&body), Some(&login)))
            .await
    }

    async fn blocking(
        &self,
        request: impl FnOnce(Http) -> Result<String> + Send + 'static,
    ) -> Result<String> {
        let http = self.clone();
        tokio::task::spawn_blocking(move || request(http))
            .await
            .unwrap_or_else(|error| Err(Error::new(format!("Request failed: {error}"))))
    }

    fn fetch_blocking(
        &self,
        url: &str,
        json_body: Option<&str>,
        login: Option<&str>,
    ) -> Result<String> {
        #[allow(clippy::infallible_destructuring_match)] // In tests it is not.
        let agent = match self {
            Http::Real(agent) => agent,
            #[cfg(test)]
            Http::Fake(answer) => return answer(url, json_body),
        };
        let response = match json_body {
            Some(body) => {
                let mut request = agent.post(url).header("Content-Type", "application/json");
                if let Some(login) = login {
                    let basic = base64::engine::general_purpose::STANDARD.encode(login);
                    request = request.header("Authorization", format!("Basic {basic}"));
                }
                request.send(body)
            }
            None => agent.get(url).call(),
        };
        response
            .and_then(|mut response| {
                let body = response.body_mut().with_config().limit(MAX_BODY_BYTES);
                body.read_to_string()
            })
            .map_err(|error| {
                let reason = match error {
                    ureq::Error::BadUri(_) => "the address is not valid".to_string(),
                    error => error.to_string(),
                };
                Error::new(format!("{}: {reason}", host(url)))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_named_without_what_may_be_secret() {
        for (url, named) in [
            ("https://rpc.example.org/v1/secret", "rpc.example.org"),
            ("https://user:secret@example.org/", "example.org"),
            ("http://127.0.0.1:8332", "127.0.0.1:8332"),
            ("https://example.org?key=secret", "example.org"),
            ("https://example.org/a@secret", "example.org"),
            ("example.org/secret", "example.org"),
        ] {
            assert_eq!(host(url), named);
        }
    }

    #[tokio::test]
    async fn an_error_names_the_host_only() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        // Nobody listens there any more.
        drop(server);
        for (url, named) in [
            (
                format!("http://{address}/v1/secret?a=secret"),
                address.to_string(),
            ),
            (
                "secret".to_string(),
                "secret: the address is not valid".to_string(),
            ),
        ] {
            let error = Http::new().fetch(url, None).await.unwrap_err().to_string();
            assert!(error.starts_with(&named), "{error}");
            assert_eq!(
                error.matches("secret").count(),
                named.matches("secret").count()
            );
        }
    }
}
