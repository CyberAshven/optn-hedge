//! Fulcrum servers, asked over the Electrum protocol. Each of them has a
//! connection of its own, so the next one takes over at once when one is lost.

use crate::chain::{all, Tip, Utxo};
use crate::http::tls_provider;
use optn_core::address::Network;
use optn_core::crypto::{hash256, sha256};
use optn_core::tx::TokenAmount;
use optn_core::{bail, Error, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fmt;
use std::mem::discriminant;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::rustls::{self, pki_types::ServerName};
use tokio_rustls::TlsConnector;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerAddress {
    pub host: String,
    pub port: u16,
    pub tls: bool,
}

impl ServerAddress {
    /// `host:port[:tcp|:tls]`. Ports 50001 and 60001 are plain TCP by convention, the rest TLS.
    pub fn parse(text: &str) -> Result<ServerAddress> {
        let mut parts = text.trim().split(':');
        let (Some(host), Some(port), transport, None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            bail!("An Electrum server is written host:port[:tcp|:tls], got \"{text}\".");
        };
        let port = match port.parse::<u16>() {
            Ok(port) if port > 0 && !host.is_empty() => port,
            _ => bail!("An Electrum server is written host:port[:tcp|:tls], got \"{text}\"."),
        };
        let tls = match transport {
            None => !matches!(port, 50001 | 60001),
            Some("tcp") => false,
            Some("tls" | "tcp_tls") => true,
            Some(other) => bail!(
                "Electrum transport \"{other}\" is not supported; use the tcp or tls port of {host}."
            ),
        };
        Ok(ServerAddress {
            host: host.to_string(),
            port,
            tls,
        })
    }
}

impl fmt::Display for ServerAddress {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        write!(out, "{}:{}", self.host, self.port)
    }
}

const PROTOCOL_VERSION: &str = "1.4.1";
/// How often all servers are looked at.
pub const LOOK_EVERY: Duration = Duration::from_secs(30);
/// For a connection and for each answer.
const PATIENCE: Duration = Duration::from_secs(10);
/// A server that is this many blocks behind the others is not asked.
const BLOCKS_BEHIND: i64 = 2;
/// So many have to answer before one of them can be called behind. With two,
/// nobody knows which of them is right.
const MIN_COMPARED: usize = 3;
/// A transaction goes to this many servers at once.
const SEND_TO: usize = 3;
/// Longest answer read. The largest transaction is 1 MB, 2 MB in hex.
const MAX_ANSWER_BYTES: u64 = 16 * 1024 * 1024;
const NO_HEIGHT: &str = "it does not say how high the chain is";

/// A block after every split of the chain so far, with its height. The first
/// block does not do: other coins and another test network have the same.
fn checkpoint(network: Network) -> (u32, &'static str) {
    match network {
        Network::Mainnet => (
            932_228,
            "0000000000000000005a48a20e13f038be389952014373478b6a6a90d40e4680",
        ),
        Network::Chipnet => (
            284_827,
            "000000007af65a6e8853f858b3f2a8e7edabe41e6264410276705b324267d7d8",
        ),
    }
}

/// Asks the servers in the order they are listed, so the first one does the
/// work and the others stand in for it.
pub struct Electrum {
    servers: Vec<Arc<Server>>,
    /// The height that at least half of the servers had at the last look, 0 before the first.
    common_height: Arc<AtomicI64>,
    /// When the last look ended. Held while one is under way.
    looked: tokio::sync::Mutex<Option<Instant>>,
    patience: Duration,
}

struct Server {
    address: ServerAddress,
    network: Network,
    tls: TlsConnector,
    common_height: Arc<AtomicI64>,
    patience: Duration,
    /// Held while a connection is made, so that only one is.
    connecting: tokio::sync::Mutex<()>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    connection: Option<Arc<Connection>>,
    /// `None` before the first connection.
    height: Option<i64>,
    /// Why it is left out until a look finds it well again.
    lost: Option<String>,
    /// The last trouble that went to the log.
    told: Option<Trouble>,
}

/// Why a server is not asked.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Trouble {
    Lost(String),
    Behind(i64),
}

impl fmt::Display for Trouble {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Trouble::Lost(reason) => out.write_str(reason),
            Trouble::Behind(blocks) => write!(out, "{blocks} blocks behind the others"),
        }
    }
}

/// What `/health` tells about the servers. It names none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ChainServers {
    pub listed: usize,
    /// Those that answer and are not behind.
    pub answering: usize,
    /// Of the first of these.
    pub height: Option<i64>,
}

type Waiting = HashMap<u64, oneshot::Sender<Answer>>;

struct Connection {
    requests: mpsc::UnboundedSender<String>,
    /// `None` once the connection is gone.
    waiting: Arc<Mutex<Option<Waiting>>>,
    next_id: AtomicU64,
    tasks: [tokio::task::AbortHandle; 2],
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Deserialize)]
struct Answer {
    id: Option<u64>,
    #[serde(default)]
    result: Value,
    error: Option<Value>,
}

#[derive(Debug, PartialEq, Eq)]
enum CallError {
    /// The server says no, and so would the others.
    Refused(Error),
    /// This server cannot answer, another one may.
    Unable(Error),
    /// The connection is of no use any more.
    Lost(Error),
}

impl CallError {
    fn into_inner(self) -> Error {
        match self {
            CallError::Refused(error) | CallError::Unable(error) | CallError::Lost(error) => error,
        }
    }
}

#[derive(Deserialize)]
struct Unspent {
    tx_hash: String,
    tx_pos: u32,
    value: i64,
    height: i64,
    token_data: Option<TokenData>,
}

#[derive(Deserialize)]
struct TokenData {
    #[serde(flatten)]
    held: TokenAmount,
    nft: Option<Value>,
}

/// Electrum names a script by its reversed SHA-256.
pub fn script_hash(locking_bytecode: &[u8]) -> String {
    let mut hash = sha256(locking_bytecode);
    hash.reverse();
    hex::encode(hash)
}

/// The id of the block with this header.
fn block_id(header_hex: &str) -> String {
    let mut hash = hash256(&hex::decode(header_hex).unwrap_or_default());
    hash.reverse();
    hex::encode(hash)
}

impl Electrum {
    pub fn new(servers: Vec<ServerAddress>, network: Network) -> Electrum {
        Electrum::with_patience(servers, network, PATIENCE)
    }

    fn with_patience(
        servers: Vec<ServerAddress>,
        network: Network,
        patience: Duration,
    ) -> Electrum {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let config = rustls::ClientConfig::builder_with_provider(tls_provider())
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        let tls = TlsConnector::from(Arc::new(config));
        let common_height = Arc::new(AtomicI64::new(0));
        let server = |address| {
            Arc::new(Server {
                address,
                network,
                tls: tls.clone(),
                common_height: common_height.clone(),
                patience,
                connecting: tokio::sync::Mutex::default(),
                state: Mutex::default(),
            })
        };
        Electrum {
            servers: servers.into_iter().map(server).collect(),
            common_height,
            looked: tokio::sync::Mutex::new(None),
            patience,
        }
    }

    /// Asks every server for its height, also those that were left out until now.
    pub async fn look(&self) {
        let mut looked = self.looked.lock().await;
        self.look_at_all(&mut looked).await;
    }

    /// The same for a request that found no server. Many of them can come at
    /// once, and one look does for all.
    async fn look_again(&self) {
        let mut looked = self.looked.lock().await;
        if !looked.is_some_and(|ended| ended.elapsed() < self.patience / 2) {
            self.look_at_all(&mut looked).await;
        }
    }

    async fn look_at_all(&self, looked: &mut Option<Instant>) {
        let heights = all(self.servers.iter().map(|server| server.look())).await;
        let heights: Vec<i64> = heights.into_iter().flatten().collect();
        if let Some(height) = common_height(heights) {
            self.common_height.store(height, Ordering::Relaxed);
        }
        self.servers.iter().for_each(|server| server.tell());
        *looked = Some(Instant::now());
    }

    pub fn servers(&self) -> ChainServers {
        let well = self.servers.iter().filter(|server| server.is_well());
        let heights: Vec<i64> = well.filter_map(|server| server.state().height).collect();
        ChainServers {
            listed: self.servers.len(),
            answering: heights.len(),
            height: heights.first().copied(),
        }
    }

    /// What is wrong with the servers, without their addresses: anybody can get to read it.
    fn nobody_answers(&self) -> Error {
        let mut reasons = Vec::new();
        for trouble in self.servers.iter().filter_map(|server| server.trouble()) {
            let reason = trouble.to_string();
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
        Error::new(format!("No chain server answers: {}.", reasons.join("; ")))
    }

    /// The answer of the first server that has one.
    pub async fn request<T: DeserializeOwned>(&self, method: &str, parameters: Value) -> Result<T> {
        let started = Instant::now();
        let mut unable = None;
        for has_looked in [false, true] {
            for server in &self.servers {
                if !server.is_well() {
                    continue;
                }
                match server.answer(method, &parameters).await {
                    Ok(result) => return Ok(result),
                    Err(CallError::Refused(error)) => return Err(error),
                    Err(CallError::Unable(error)) => {
                        unable.get_or_insert(error);
                    }
                    Err(CallError::Lost(_)) => {}
                }
                if started.elapsed() > 2 * self.patience {
                    return Err(unable.unwrap_or_else(|| self.nobody_answers()));
                }
            }
            if unable.is_some() || has_looked {
                break;
            }
            self.look_again().await;
        }
        Err(unable.unwrap_or_else(|| self.nobody_answers()))
    }

    /// Gives a transaction to three servers at once, and to another one for each of these that
    /// cannot take it. It is sent when one of them has it.
    pub async fn broadcast(&self, txid: &str, transaction_hex: &str) -> Result<()> {
        for has_looked in [false, true] {
            // One that is behind can still pass a transaction on.
            let (mut servers, behind): (Vec<_>, Vec<_>) = self
                .servers
                .iter()
                .filter(|server| server.state().lost.is_none())
                .cloned()
                .partition(|server| server.is_well());
            servers.extend(behind);
            let mut servers = servers.into_iter().enumerate();
            let mut sending = JoinSet::new();
            let mut send_to_next = |sending: &mut JoinSet<_>| {
                if let Some((place, server)) = servers.next() {
                    let parameters = json!([transaction_hex]);
                    sending.spawn(async move { (place, server.send(&parameters).await) });
                }
            };
            for _ in 0..SEND_TO {
                send_to_next(&mut sending);
            }
            let mut refusals = Vec::new();
            while let Some(sent) = sending.join_next().await {
                match sent.expect("sending does not panic") {
                    (_, Ok(answer)) if answer == txid => {
                        // The others go on by themselves.
                        sending.detach_all();
                        return Ok(());
                    }
                    (place, Err(CallError::Refused(error))) => refusals.push((place, error)),
                    _ => send_to_next(&mut sending),
                }
            }
            if let Some((_, refusal)) = refusals.into_iter().min_by_key(|(place, _)| *place) {
                return Err(refusal);
            }
            if !has_looked {
                self.look_again().await;
            }
        }
        Err(self.nobody_answers())
    }

    pub async fn utxos(&self, locking_bytecode: &[u8]) -> Result<Vec<Utxo>> {
        let coins: Vec<Unspent> = self
            .request(
                "blockchain.scripthash.listunspent",
                json!([script_hash(locking_bytecode), "include_tokens"]),
            )
            .await?;
        let coins = coins.into_iter().map(|coin| {
            let (token, nft) = match coin.token_data {
                Some(TokenData { held, nft }) => (Some(held), nft),
                None => (None, None),
            };
            Utxo {
                txid: coin.tx_hash,
                vout: coin.tx_pos,
                satoshis: coin.value,
                height: coin.height,
                // An NFT alone comes with an amount of 0.
                token: token.filter(|token| token.amount > 0),
                has_nft: nft.is_some(),
            }
        });
        Ok(coins.collect())
    }

    pub async fn tip(&self) -> Result<Tip> {
        #[derive(Deserialize)]
        struct Newest {
            height: u32,
        }
        #[derive(Deserialize)]
        struct Headers {
            hex: String,
        }
        let Newest { height } = self
            .request("blockchain.headers.get_tip", json!([]))
            .await?;
        let first = height.saturating_sub(10);
        let headers: Headers = self
            .request(
                "blockchain.block.headers",
                json!([first, height - first + 1]),
            )
            .await?;
        Ok(Tip {
            height: height.into(),
            median_time_past: median_header_time(&headers.hex)?,
        })
    }
}

/// The height that at least half of them have. A few servers that are stuck, or that claim blocks
/// nobody else has, do not move it.
fn common_height(mut heights: Vec<i64>) -> Option<i64> {
    heights.sort_unstable();
    (heights.len() >= MIN_COMPARED).then(|| heights[heights.len() / 2])
}

impl Server {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn trouble(&self) -> Option<Trouble> {
        let state = self.state();
        if let Some(reason) = &state.lost {
            return Some(Trouble::Lost(reason.clone()));
        }
        let blocks = self.common_height.load(Ordering::Relaxed) - state.height?;
        (blocks >= BLOCKS_BEHIND).then_some(Trouble::Behind(blocks))
    }

    /// Whether requests go to it. Nothing speaks against one that was not asked yet.
    fn is_well(&self) -> bool {
        self.trouble().is_none()
    }

    /// Writes to the log when it gets into trouble and when that is over.
    fn tell(&self) {
        let trouble = self.trouble();
        let told = std::mem::replace(&mut self.state().told, trouble.clone());
        match &trouble {
            Some(trouble) if told.as_ref().map(discriminant) != Some(discriminant(trouble)) => {
                eprintln!("Chain server {} is left out: {trouble}", self.address);
            }
            None if told.is_some() => println!("Chain server {} is back.", self.address),
            _ => {}
        }
    }

    /// Its height now, or `None` when it is lost.
    async fn look(&self) -> Option<i64> {
        let connection = self.open(true).await.ok()?;
        let newest = self
            .ask(&connection, "blockchain.headers.get_tip", &json!([]))
            .await;
        let height = newest.ok().and_then(|newest| newest["height"].as_i64());
        match height {
            Some(_) => self.state().height = height,
            None => self.lose(&connection, NO_HEIGHT),
        }
        height
    }

    /// The open connection, or a new one.
    async fn connection(&self) -> std::result::Result<Arc<Connection>, CallError> {
        self.open(false).await
    }

    async fn open(&self, also_when_lost: bool) -> std::result::Result<Arc<Connection>, CallError> {
        let is_open = |connection: &Arc<Connection>| connection.is_open();
        if let Some(connection) = self.state().connection.clone().filter(is_open) {
            return Ok(connection);
        }
        let _connecting = self.connecting.lock().await;
        {
            let state = self.state();
            if let Some(connection) = state.connection.clone().filter(is_open) {
                return Ok(connection);
            }
            // Whoever had to wait for the last attempt does not wait for another one.
            if let Some(reason) = state.lost.as_ref().filter(|_| !also_when_lost) {
                return Err(CallError::Lost(Error::new(reason)));
            }
        }
        let connected = timeout(self.patience, self.connect()).await;
        let connected = connected.unwrap_or_else(|_| bail!("no connection in time"));
        let opened = match connected {
            Ok((connection, height)) => {
                let connection = Arc::new(connection);
                let mut state = self.state();
                state.connection = Some(connection.clone());
                state.height = Some(height);
                state.lost = None;
                Ok(connection)
            }
            Err(error) => {
                self.state().lost = Some(error.to_string());
                Err(CallError::Lost(error))
            }
        };
        self.tell();
        opened
    }

    async fn connect(&self) -> Result<(Connection, i64)> {
        let ServerAddress { host, port, tls } = &self.address;
        let failed = |error: std::io::Error| Error::new(error.to_string());
        let stream = TcpStream::connect((host.as_str(), *port))
            .await
            .map_err(failed)?;
        stream.set_nodelay(true).ok();
        let connection = if *tls {
            let name = ServerName::try_from(host.clone())
                .map_err(|_| Error::new("no certificate can have this name"))?;
            let stream = self.tls.connect(name, stream).await.map_err(failed)?;
            Connection::over(tokio::io::split(stream))
        } else {
            Connection::over(stream.into_split())
        };
        let ask = async |method: &str, parameters: Value| {
            let answer = connection.call(method, &parameters, self.patience).await;
            answer.map_err(CallError::into_inner)
        };
        ask("server.version", json!(["OPTN Hedge", PROTOCOL_VERSION])).await?;
        let (height, id) = checkpoint(self.network);
        let header = ask("blockchain.block.header", json!([height])).await;
        // A server that is not that far yet refuses.
        if !header.is_ok_and(|header| header.as_str().is_some_and(|hex| block_id(hex) == id)) {
            bail!("no server of {}", self.network.as_str());
        }
        let newest = ask("blockchain.headers.get_tip", json!([])).await?;
        match newest["height"].as_i64() {
            Some(height) => Ok((connection, height)),
            None => bail!("{NO_HEIGHT}"),
        }
    }

    async fn ask(
        &self,
        connection: &Arc<Connection>,
        method: &str,
        parameters: &Value,
    ) -> std::result::Result<Value, CallError> {
        let answer = connection.call(method, parameters, self.patience).await;
        let error = match answer {
            Err(CallError::Lost(error)) => error,
            Err(CallError::Unable(error)) => {
                // One hard question does not make a bad server, but a dead one answers none.
                let no_parameters = json!([]);
                let ping = connection.call("server.ping", &no_parameters, self.patience / 2);
                match ping.await {
                    Ok(_) | Err(CallError::Refused(_)) => return Err(CallError::Unable(error)),
                    Err(_) => error,
                }
            }
            answer => return answer,
        };
        self.lose(connection, &error.to_string());
        Err(CallError::Lost(error))
    }

    /// Its answer to a question about the chain, for which it has to be up to date.
    async fn answer<T: DeserializeOwned>(
        &self,
        method: &str,
        parameters: &Value,
    ) -> std::result::Result<T, CallError> {
        let connection = self.connection().await?;
        // A new connection can show that it has fallen behind.
        if let Some(trouble) = self.trouble() {
            return Err(CallError::Lost(Error::new(trouble.to_string())));
        }
        let result = self.ask(&connection, method, parameters).await?;
        serde_json::from_value(result).map_err(|error| {
            CallError::Unable(Error::new(format!(
                "Unexpected answer to {method}: {error}"
            )))
        })
    }

    async fn send(&self, parameters: &Value) -> std::result::Result<Value, CallError> {
        let connection = self.connection().await?;
        self.ask(&connection, "blockchain.transaction.broadcast", parameters)
            .await
    }

    /// Leaves the server out until a look finds it well again.
    fn lose(&self, connection: &Arc<Connection>, reason: &str) {
        connection.close();
        let mut state = self.state();
        // Many requests can fail together, the last of them when there is a new connection already.
        if (state.connection.as_ref()).is_some_and(|open| Arc::ptr_eq(open, connection)) {
            state.connection = None;
            state.lost = Some(reason.to_string());
            drop(state);
            self.tell();
        }
    }
}

impl Connection {
    fn over<R, W>((reader, writer): (R, W)) -> Connection
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let waiting = Arc::new(Mutex::new(Some(Waiting::new())));
        let (requests, queue) = mpsc::unbounded_channel();
        let reading = read_answers(reader, waiting.clone());
        let writing = write_requests(writer, queue, waiting.clone());
        let tasks = [tokio::spawn(reading), tokio::spawn(writing)];
        Connection {
            requests,
            waiting,
            next_id: AtomicU64::new(0),
            tasks: tasks.map(|task| task.abort_handle()),
        }
    }

    fn is_open(&self) -> bool {
        self.waiting.lock().unwrap().is_some()
    }

    /// Every request that still waits is told.
    fn close(&self) {
        self.waiting.lock().unwrap().take();
        self.tasks.iter().for_each(|task| task.abort());
    }

    async fn call(
        &self,
        method: &str,
        parameters: &Value,
        patience: Duration,
    ) -> std::result::Result<Value, CallError> {
        let closed = || CallError::Lost(Error::new("the connection was closed"));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        match self.waiting.lock().unwrap().as_mut() {
            Some(waiting) => waiting.insert(id, sender),
            None => return Err(closed()),
        };
        let mut request =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": parameters}).to_string();
        request.push('\n');
        if self.requests.send(request).is_err() {
            return Err(closed());
        }
        let answer = match timeout(patience, receiver).await {
            Err(_) => return Err(CallError::Unable(Error::new("no answer in time"))),
            Ok(Err(_)) => return Err(closed()),
            Ok(Ok(answer)) => answer,
        };
        let Some(error) = answer.error.filter(|error| !error.is_null()) else {
            return Ok(answer.result);
        };
        let message = error["message"].as_str().map(str::to_string);
        let message = Error::new(message.unwrap_or_else(|| error.to_string()));
        // Fulcrum: 1 and 2 are about the question, with what its node said to it. -32602 is a wrong
        // parameter. The rest is about the server: its node is away, or it has too much to do.
        Err(match error["code"].as_i64() {
            Some(1 | 2 | -32602) => CallError::Refused(message),
            _ => CallError::Unable(message),
        })
    }
}

/// Writes whole lines, one after the other. Whoever asks can give up at any
/// time, and half a line would spoil the connection for everybody else.
async fn write_requests(
    mut writer: impl AsyncWrite + Unpin,
    mut queue: mpsc::UnboundedReceiver<String>,
    waiting: Arc<Mutex<Option<Waiting>>>,
) {
    while let Some(line) = queue.recv().await {
        let written = writer.write_all(line.as_bytes()).await;
        if written.is_err() || writer.flush().await.is_err() {
            break;
        }
    }
    waiting.lock().unwrap().take();
}

async fn read_answers(reader: impl AsyncRead + Unpin, waiting: Arc<Mutex<Option<Waiting>>>) {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut answer = (&mut reader).take(MAX_ANSWER_BYTES);
        let read = answer.read_until(b'\n', &mut line).await;
        if read.is_err() || line.last() != Some(&b'\n') {
            break;
        }
        let Ok(answer) = serde_json::from_slice::<Answer>(&line) else {
            break;
        };
        let Some(id) = answer.id else {
            continue;
        };
        let receiver = waiting.lock().unwrap().as_mut().and_then(|w| w.remove(&id));
        if let Some(receiver) = receiver {
            // Nobody listens any more when the request ran out of time.
            let _ = receiver.send(answer);
        }
    }
    // Dropping the senders tells every request that is still waiting.
    waiting.lock().unwrap().take();
}

/// Median time of a run of raw 80-byte block headers.
fn median_header_time(headers_hex: &str) -> Result<i64> {
    let bytes = hex::decode(headers_hex).unwrap_or_default();
    let (headers, rest) = bytes.as_chunks::<80>();
    if headers.is_empty() || !rest.is_empty() {
        bail!("Block headers have an unexpected length.");
    }
    let mut times: Vec<u32> = headers
        .iter()
        .map(|header| u32::from_le_bytes(header[68..72].try_into().unwrap()))
        .collect();
    times.sort_unstable();
    Ok(times[times.len() / 2].into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio::sync::watch;

    /// The header of the checkpoint on chipnet.
    const HEADER: &str = "00000020e563f1a6532f50b98a145f5032f8dd969744967bc8bb7a496cfdcf24000000000a1ecc24fe8533ededc1e8d0b4e53588c1818f13dc8ed081edd24f41fd27357c969a4669ffff001d06377029";
    const TIP: &str = "blockchain.headers.get_tip";
    const SEND: &str = "blockchain.transaction.broadcast";
    /// Longer than anything on this computer takes.
    const LONG: Duration = Duration::from_secs(20);

    #[derive(Clone)]
    enum Reply {
        Result(Value),
        Error(i64, &'static str),
        Silence,
        HangUp,
        HalfALine,
    }

    /// A server that answers a method it was not told about with its port and the method.
    struct TestServer {
        address: ServerAddress,
        replies: Arc<Mutex<HashMap<&'static str, Reply>>>,
        asked: Arc<Mutex<Vec<String>>>,
        is_away: watch::Sender<bool>,
    }

    impl TestServer {
        async fn start() -> TestServer {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (is_away, away) = watch::channel(false);
            let server = TestServer {
                address: ServerAddress::parse(&format!("127.0.0.1:{port}:tcp")).unwrap(),
                replies: Arc::default(),
                asked: Arc::default(),
                is_away,
            };
            server.on("blockchain.block.header", Reply::Result(json!(HEADER)));
            server.at_height(1_000);
            let (replies, asked) = (server.replies.clone(), server.asked.clone());
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let (replies, asked, mut away) = (replies.clone(), asked.clone(), away.clone());
                    let talk = async move {
                        let (reader, mut writer) = stream.into_split();
                        let mut lines = BufReader::new(reader).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            let request: Value = serde_json::from_str(&line).unwrap();
                            let method = request["method"].as_str().unwrap();
                            asked.lock().unwrap().push(method.to_string());
                            let reply = replies.lock().unwrap().get(method).cloned();
                            let reply = reply.unwrap_or(Reply::Result(json!([port, method])));
                            let id = &request["id"];
                            let answer = match reply {
                                Reply::Result(result) => json!({"id": id, "result": result}),
                                Reply::Error(code, message) => {
                                    json!({"id": id, "error": {"code": code, "message": message}})
                                }
                                Reply::Silence => continue,
                                Reply::HangUp => return,
                                Reply::HalfALine => {
                                    writer.write_all(b"{\"id\": 1, \"res").await.unwrap();
                                    return;
                                }
                            };
                            let line = format!("{answer}\n");
                            if writer.write_all(line.as_bytes()).await.is_err() {
                                return;
                            }
                        }
                    };
                    tokio::spawn(async move {
                        tokio::select! {
                            _ = away.wait_for(|away| *away) => {}
                            () = talk => {}
                        }
                    });
                }
            });
            server
        }

        fn on(&self, method: &'static str, reply: Reply) {
            self.replies.lock().unwrap().insert(method, reply);
        }

        fn at_height(&self, height: i64) {
            self.on(TIP, Reply::Result(json!({"height": height, "hex": ""})));
        }

        fn is_away(&self, is_away: bool) {
            self.is_away.send_replace(is_away);
        }

        fn asked(&self, method: &str) -> usize {
            let asked = self.asked.lock().unwrap();
            asked.iter().filter(|known| *known == method).count()
        }

        fn port(&self) -> u16 {
            self.address.port
        }
    }

    async fn start<const N: usize>() -> [TestServer; N] {
        let servers = all((0..N).map(|_| TestServer::start())).await;
        servers.try_into().ok().unwrap()
    }

    fn electrum(servers: &[TestServer]) -> Electrum {
        let addresses = servers.iter().map(|server| server.address.clone());
        Electrum::with_patience(addresses.collect(), Network::Chipnet, LONG)
    }

    /// Gives up soon, for tests in which a server says nothing.
    fn impatient(servers: &[TestServer]) -> Electrum {
        let addresses = servers.iter().map(|server| server.address.clone());
        let patience = Duration::from_millis(400);
        Electrum::with_patience(addresses.collect(), Network::Chipnet, patience)
    }

    /// Which server answers.
    async fn ask(electrum: &Electrum, method: &str) -> Result<u16> {
        let answer = electrum.request::<(u16, String)>(method, json!([])).await;
        answer.map(|(port, _)| port)
    }

    #[test]
    fn server_addresses() {
        let parse = |text| ServerAddress::parse(text).map(|s| (s.host, s.port, s.tls));
        assert_eq!(parse("a.b:50002"), Ok(("a.b".into(), 50002, true)));
        assert_eq!(parse("a.b:50001"), Ok(("a.b".into(), 50001, false)));
        assert_eq!(parse("a.b:7:tcp"), Ok(("a.b".into(), 7, false)));
        assert_eq!(parse("a.b:50001:tls"), Ok(("a.b".into(), 50001, true)));
        for wrong in [
            "a.b",
            ":50002",
            "a.b:0",
            "a.b:70000",
            "a.b:50004:wss",
            "a:1:tcp:x",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn median_time_is_the_middle_header() {
        let header = |time: u32| {
            let mut header = [0u8; 80];
            header[68..72].copy_from_slice(&time.to_le_bytes());
            hex::encode(header)
        };
        let headers = [5, 1, 9, 3, 7].map(header).concat();
        assert_eq!(median_header_time(&headers), Ok(5));
        assert_eq!(median_header_time(&header(8)), Ok(8));
        assert!(median_header_time("").is_err());
        assert!(median_header_time(&headers[2..]).is_err());
    }

    #[test]
    fn half_of_the_servers_say_how_high_the_chain_is() {
        for (heights, expected) in [
            (vec![], None),
            (vec![9], None),
            (vec![9, 5], None),
            (vec![9, 5, 9], Some(9)),
            (vec![5, 9, 5], Some(5)),
            (vec![9, 5, 9, 5], Some(9)),
            (vec![5, 9, 5, 9, 5], Some(5)),
        ] {
            assert_eq!(common_height(heights.clone()), expected, "{heights:?}");
        }
    }

    #[tokio::test]
    async fn requests_share_a_connection() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        let answers = all(["a", "b", "c"].into_iter().map(|m| ask(&electrum, m))).await;
        assert_eq!(answers, [(); 3].map(|()| Ok(servers[0].port())));
        assert_eq!(servers[0].asked("server.version"), 1);
        assert_eq!(servers[1].asked("server.version"), 0);
    }

    #[tokio::test]
    async fn the_next_server_stands_in_for_one_that_is_lost_until_it_is_back() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        let [first, second] = servers.each_ref().map(TestServer::port);
        servers[0].on("hang up", Reply::HangUp);
        servers[0].on("half a line", Reply::HalfALine);
        for failing in ["hang up", "half a line"] {
            assert_eq!(ask(&electrum, "a").await, Ok(first));
            assert_eq!(ask(&electrum, failing).await, Ok(second), "{failing}");
            // Only a look brings it back, so nobody has to try it first.
            assert_eq!(ask(&electrum, "a").await, Ok(second));
            electrum.look().await;
        }
        servers[0].is_away(true);
        assert_eq!(ask(&electrum, "a").await, Ok(second));
        electrum.look().await;
        assert_eq!(ask(&electrum, "a").await, Ok(second));
        servers[0].is_away(false);
        electrum.look().await;
        assert_eq!(ask(&electrum, "a").await, Ok(first));
    }

    #[tokio::test]
    async fn a_server_that_answers_nothing_is_left_out_and_a_slow_answer_is_no_reason() {
        let servers = start::<2>().await;
        let electrum = impatient(&servers);
        let [first, second] = servers.each_ref().map(TestServer::port);
        servers[0].on("slow", Reply::Silence);
        assert_eq!(ask(&electrum, "slow").await, Ok(second));
        assert_eq!(ask(&electrum, "a").await, Ok(first));
        servers[0].on("server.ping", Reply::Silence);
        servers[0].asked.lock().unwrap().clear();
        let later = async |wait| {
            tokio::time::sleep(wait).await;
            ask(&electrum, "slow").await
        };
        // Another one on this connection does not wait for its own time to run out.
        let waiting = [Duration::ZERO, Duration::from_millis(300)].into_iter();
        assert_eq!(all(waiting.map(later)).await, [Ok(second), Ok(second)]);
        assert_eq!(servers[0].asked("server.ping"), 1);
        assert_eq!(ask(&electrum, "a").await, Ok(second));
        assert_eq!(servers[0].asked("a"), 0);
    }

    #[tokio::test]
    async fn requests_that_wait_for_a_connection_do_not_try_it_one_after_the_other() {
        let servers = start::<2>().await;
        let electrum = impatient(&servers);
        servers[0].on("server.version", Reply::Silence);
        let waiting = ["a", "b", "c"].into_iter().map(|m| ask(&electrum, m));
        let second = servers[1].port();
        assert_eq!(all(waiting).await, [Ok(second), Ok(second), Ok(second)]);
        assert_eq!(servers[0].asked("server.version"), 1);
    }

    #[tokio::test]
    async fn a_server_that_is_found_after_a_long_search_is_asked() {
        let servers = start::<2>().await;
        let electrum = impatient(&servers);
        servers[1].is_away(true);
        electrum.look().await;
        servers[1].is_away(false);
        *electrum.looked.lock().await = None;
        // The search takes longer than a request looks for further servers.
        servers[0].on("a", Reply::Silence);
        servers[0].on("server.ping", Reply::Silence);
        servers[0].on("server.version", Reply::Silence);
        assert_eq!(ask(&electrum, "a").await, Ok(servers[1].port()));
    }

    #[tokio::test]
    async fn a_question_that_takes_too_long_is_not_put_to_everybody() {
        let servers = start::<3>().await;
        let electrum = impatient(&servers);
        electrum.look().await;
        let silent = |server: &TestServer| server.on("slow", Reply::Silence);
        servers.iter().for_each(silent);
        let error = ask(&electrum, "slow").await.unwrap_err();
        assert_eq!(error, Error::new("no answer in time"));
        assert_eq!(servers.each_ref().map(|s| s.asked("slow")), [1, 1, 0]);
        assert_eq!(electrum.servers().answering, 3);
    }

    #[tokio::test]
    async fn a_request_that_fails_late_does_not_cost_the_new_connection() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        electrum.look().await;
        let (server, old) = (&electrum.servers[0], servers_connection(&electrum, 0));
        server.lose(&old, "gone");
        assert!(!server.is_well());
        electrum.look().await;
        server.lose(&old, "gone");
        assert!(server.is_well());
        assert_eq!(ask(&electrum, "a").await, Ok(servers[0].port()));
    }

    #[tokio::test]
    async fn a_server_two_blocks_behind_is_not_asked() {
        let servers = start::<4>().await;
        let [first, second, third, _] = servers.each_ref().map(TestServer::port);
        let electrum = electrum(&servers);
        let asked_at = async |heights: [i64; 4]| {
            for (server, height) in servers.iter().zip(heights) {
                server.at_height(height);
            }
            electrum.look().await;
            ask(&electrum, "a").await.unwrap()
        };
        assert_eq!(asked_at([999, 1_000, 1_000, 1_000]).await, first);
        assert_eq!(asked_at([998, 1_000, 1_000, 1_000]).await, second);
        assert_eq!(asked_at([998, 998, 1_000, 1_000]).await, third);
        // One that claims blocks nobody else has takes nothing over.
        assert_eq!(asked_at([1_000, 1_000, 1_000, 9_000]).await, first);
        assert_eq!(asked_at([998, 998, 998, 1_000]).await, first);

        assert_eq!(asked_at([998, 1_000, 1_000, 1_000]).await, second);
        servers[1].is_away(true);
        servers[2].is_away(true);
        // What the others said before still counts when they are gone.
        assert_eq!(asked_at([998, 0, 0, 1_000]).await, servers[3].port());
        assert_eq!(asked_at([999, 0, 0, 1_000]).await, first);
    }

    #[tokio::test]
    async fn a_server_that_comes_back_behind_is_not_asked_either() {
        let servers = start::<3>().await;
        let electrum = electrum(&servers);
        electrum.look().await;
        assert_eq!(ask(&electrum, "a").await, Ok(servers[0].port()));
        // Its connection ends without a request, and the next one goes to a server that starts again.
        servers[0].is_away(true);
        servers[0].at_height(998);
        let connection = servers_connection(&electrum, 0);
        while connection.is_open() {
            tokio::task::yield_now().await;
        }
        servers[0].is_away(false);
        assert_eq!(ask(&electrum, "a").await, Ok(servers[1].port()));
        assert_eq!(servers[0].asked("a"), 1);
    }

    #[tokio::test]
    async fn with_two_servers_nobody_knows_which_one_is_behind() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        servers[0].at_height(5);
        electrum.look().await;
        assert_eq!(ask(&electrum, "a").await, Ok(servers[0].port()));
    }

    #[tokio::test]
    async fn a_server_of_another_network_is_never_asked() {
        let servers = start::<3>().await;
        let electrum = electrum(&servers);
        // The first block of chipnet, which testnet 4 has as well, and a server that is not that far.
        let genesis = "0100000000000000000000000000000000000000000000000000000000000000000000003ba3edfd7a7b12b27ac72c3e67768f617fc81bc3888a51323a9fb8aa4b1e5e4af1a93c5fffff001d01d3cd06";
        servers[0].on("blockchain.block.header", Reply::Result(json!(genesis)));
        let refusal = Reply::Error(1, "Invalid height");
        servers[1].on("blockchain.block.header", refusal);
        assert_eq!(ask(&electrum, "a").await, Ok(servers[2].port()));
        electrum.look().await;
        assert_eq!(ask(&electrum, "a").await, Ok(servers[2].port()));
        assert_eq!((servers[0].asked("a"), servers[1].asked("a")), (0, 0));
        servers[2].is_away(true);
        let error = ask(&electrum, "a").await.unwrap_err().to_string();
        assert!(error.contains("no server of chipnet"), "{error}");
        let on_mainnet =
            Electrum::with_patience(vec![servers[2].address.clone()], Network::Mainnet, LONG);
        servers[2].is_away(false);
        let error = ask(&on_mainnet, "a").await.unwrap_err().to_string();
        assert!(error.contains("no server of mainnet"), "{error}");
    }

    #[tokio::test]
    async fn a_refusal_counts_and_a_server_in_trouble_passes_the_question_on() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        let [_, second] = servers.each_ref().map(TestServer::port);
        for code in [1, 2, -32602] {
            servers[0].on("a", Reply::Error(code, "no"));
            assert_eq!(ask(&electrum, "a").await, Err(Error::new("no")), "{code}");
        }
        assert_eq!(servers[1].asked("a"), 0);
        for code in [3, 4, -32601, -32603] {
            servers[0].on("a", Reply::Error(code, "my node is away"));
            assert_eq!(ask(&electrum, "a").await, Ok(second), "{code}");
        }
        servers[0].on("a", Reply::Result(json!("nonsense")));
        assert_eq!(ask(&electrum, "a").await, Ok(second));
        servers[1].on("a", Reply::Error(4, "too much to do"));
        let error = ask(&electrum, "a").await.unwrap_err().to_string();
        assert!(error.contains("Unexpected answer to a"), "{error}");
        // The first one is well all the same.
        assert_eq!(ask(&electrum, "b").await, Ok(servers[0].port()));
    }

    #[tokio::test]
    async fn without_any_server_the_error_says_why_and_not_where() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        electrum.look().await;
        let state = |answering, height| ChainServers {
            listed: 2,
            answering,
            height,
        };
        assert_eq!(electrum.servers(), state(2, Some(1_000)));
        servers.iter().for_each(|server| server.is_away(true));
        electrum.look().await;
        assert_eq!(electrum.servers(), state(0, None));
        let error = ask(&electrum, "a").await.unwrap_err().to_string();
        assert!(error.starts_with("No chain server answers: "), "{error}");
        for server in &servers {
            let ServerAddress { host, port, .. } = &server.address;
            assert!(!error.contains(host) && !error.contains(&port.to_string()));
        }
        // A request looks for itself, but not right after the last look.
        servers[1].is_away(false);
        assert!(ask(&electrum, "a").await.is_err());
        *electrum.looked.lock().await = None;
        assert_eq!(ask(&electrum, "a").await, Ok(servers[1].port()));
        assert_eq!(electrum.servers(), state(1, Some(1_000)));
    }

    #[tokio::test]
    async fn a_transaction_goes_to_three_servers() {
        let servers = start::<4>().await;
        let takes = |server: &TestServer| server.on(SEND, Reply::Result(json!("id")));
        let refuses = |server: &TestServer, why| server.on(SEND, Reply::Error(1, why));
        let sent = || servers.each_ref().map(|server| server.asked(SEND));
        let send = async || {
            // As at the start, with every server well.
            let electrum = electrum(&servers);
            electrum.look().await;
            electrum.broadcast("id", "00").await
        };
        servers.iter().for_each(takes);
        assert_eq!(send().await, Ok(()));
        // It is sent as soon as one has it. The others go on.
        let arrived = timeout(LONG, async {
            while sent() != [1, 1, 1, 0] {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        arrived.await.expect("three servers get it");

        refuses(&servers[0], "first");
        refuses(&servers[1], "second");
        assert_eq!(send().await, Ok(()));
        assert_eq!(sent(), [2, 2, 2, 0]);
        // Three who say no are enough, and the first of them is the one that is quoted.
        refuses(&servers[2], "third");
        assert_eq!(send().await, Err(Error::new("first")));
        assert_eq!(sent(), [3, 3, 3, 0]);
        // One that cannot say anything about it is replaced.
        for reply in [
            Reply::HangUp,
            Reply::Error(-32603, "my node is away"),
            Reply::Result(json!("another id")),
        ] {
            servers[2].on(SEND, reply);
            assert_eq!(send().await, Ok(()));
        }
        assert_eq!(sent(), [6, 6, 6, 3]);
    }

    #[tokio::test]
    async fn a_transaction_gets_out_as_long_as_one_server_is_left() {
        let servers = start::<4>().await;
        let electrum = electrum(&servers);
        servers[3].on(SEND, Reply::Result(json!("id")));
        servers[3].at_height(998);
        electrum.look().await;
        servers[..3].iter().for_each(|server| server.is_away(true));
        // The last one is behind. Nothing is read from it, but it can pass a transaction on.
        assert_eq!(electrum.broadcast("id", "00").await, Ok(()));
        assert!(ask(&electrum, "a").await.is_err());
        servers[3].is_away(true);
        assert!(electrum.broadcast("id", "00").await.is_err());
        servers[3].is_away(false);
        *electrum.looked.lock().await = None;
        assert_eq!(electrum.broadcast("id", "00").await, Ok(()));
    }

    fn servers_connection(electrum: &Electrum, server: usize) -> Arc<Connection> {
        electrum.servers[server].state().connection.clone().unwrap()
    }

    #[tokio::test]
    async fn a_request_that_is_given_up_leaves_no_half_line_behind() {
        let servers = start::<1>().await;
        let electrum = electrum(&servers);
        ask(&electrum, "a").await.unwrap();
        // More than fits into the buffers of the connection.
        let long = json!(["x".repeat(32 << 20)]);
        let mut long = Box::pin(electrum.request::<Value>("b", long));
        std::future::poll_fn(|context| {
            assert!(std::future::Future::poll(long.as_mut(), context).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        drop(long);
        let connection = servers_connection(&electrum, 0);
        assert_eq!(ask(&electrum, "c").await, Ok(servers[0].port()));
        assert!(Arc::ptr_eq(&connection, &servers_connection(&electrum, 0)));
    }
}
