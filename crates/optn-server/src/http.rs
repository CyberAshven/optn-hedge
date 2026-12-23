//! Outgoing HTTP: oracle relays, exchanges and JSON-RPC nodes.

use base64::Engine;
use optn_core::{Error, Result};
use std::sync::Arc;
use std::time::Duration;
use tokio_rustls::rustls::crypto::{ring, CryptoProvider};
use ureq::tls::{TlsConfig, TlsProvider};

const TIMEOUT: Duration = Duration::from_secs(5);
/// A page of 500 signed prices is about 200 kB.
const MAX_BODY_BYTES: u64 = 4 * 1024 * 1024;

/// `ring` has no post-quantum key exchange, which rustls discourages. What goes
/// over these connections is public anyway: prices and chain data. The
/// alternative builds a large C library.
#[allow(deprecated)]
pub fn tls_provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

#[cfg(test)]
pub type FakeHttp = Arc<dyn Fn(&str, Option<&str>) -> Result<String> + Send + Sync>;

#[derive(Clone)]
pub enum Http {
    Real(ureq::Agent),
    #[cfg(test)]
    Fake(FakeHttp),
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
                // The address without its query, which can be long.
                let host = url.split('?').next().unwrap_or(url);
                Error::new(format!("{host}: {error}"))
            })
    }
}
