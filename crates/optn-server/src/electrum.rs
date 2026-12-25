//! Fulcrum servers, asked over the Electrum protocol. Each of them has a
//! connection of its own, so the next one takes over at once when one is lost.

use crate::chain::{all, HistoryItem, Nft, Tip, Utxo};
use crate::http::tls_provider;
use optn_core::address::Network;
use optn_core::crypto::{hash256, sha256};
use optn_core::tx::{TokenAmount, Transaction};
use optn_core::{bail, Error, Result, SATS_PER_BCH};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fmt;
use std::mem::discriminant;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch, Semaphore};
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
const GET_TRANSACTION: &str = "blockchain.transaction.get";
const LIST_COINS: &str = "blockchain.scripthash.listunspent";
const LIST_HISTORY: &str = "blockchain.scripthash.get_history";
/// The answer can have many megabytes.
const LONG_QUESTIONS: [&str; 3] = [GET_TRANSACTION, LIST_COINS, LIST_HISTORY];
/// So many of these are put to one server at once, each on a connection of its own. Fulcrum hangs
/// up on whoever is to get another answer while more than 8 MB still wait, and it takes 12
/// connections from one address.
pub const SEATS: usize = 3;
/// How often all servers are looked at.
pub const LOOK_EVERY: Duration = Duration::from_secs(30);
/// For a connection and for each answer.
const PATIENCE: Duration = Duration::from_secs(10);
/// Whoever takes longer for an answer is slow.
const SLOW: Duration = Duration::from_millis(2_500);
/// A server that is this many blocks behind the others is not asked.
const BLOCKS_BEHIND: i64 = 2;
/// So many have to answer before one of them can be called behind. With two,
/// nobody knows which of them is right.
const MIN_COMPARED: usize = 3;
/// A server that was slow, answered nonsense, or refused what another one answers, is asked after
/// the others for so long.
const DOUBTED_FOR: Duration = Duration::from_secs(300);
/// A transaction goes to this many servers at once.
const SEND_TO: usize = 3;
/// Longest answer read. The largest transaction is 1 MB, 2 MB in hex.
const MAX_ANSWER_BYTES: u64 = 16 * 1024 * 1024;
pub const TOO_LONG: &str = "The answer of the chain server is too long.";
/// An answer with more bytes can take its time.
const LONG_ANSWER_BYTES: usize = 1024 * 1024;
/// A server that says so much in a row that nobody asked for is hung up on. An answer that comes
/// after its question was given up is no reason.
const MAX_UNASKED: usize = 1_000;
/// So many characters of what a server says about a question are passed on.
const MAX_TEXT: usize = 300;
/// All coins there will ever be.
const MAX_SATOSHIS: i64 = 21_000_000 * SATS_PER_BCH as i64;

/// A block after every split of the chain so far, with its height. The first
/// block does not do: other coins and another test network have the same.
pub fn checkpoint(network: Network) -> (u32, &'static str) {
    match network {
        Network::Mainnet => (
            932_228,
            "0000000000000000005a48a20e13f038be389952014373478b6a6a90d40e4680",
        ),
        Network::Chipnet => (
            390_000,
            "0000000000bbbc7baf40311bba2f9bb72cff7845681264956ae65dfcd7a34f81",
        ),
    }
}

/// Asks the servers in the order they are listed, so the first one does the
/// work and the others stand in for it.
pub struct Electrum {
    servers: Vec<Arc<Server>>,
    /// The height that at least half of the servers had at the last look, 0 before the first.
    common_height: Arc<AtomicI64>,
    /// Whether there was a chance to compare the servers.
    compared: watch::Sender<bool>,
    /// The last look. Held while one is under way.
    looked: tokio::sync::Mutex<Option<Look>>,
    patience: Duration,
}

struct Look {
    ended: Instant,
    found_one: bool,
}

struct Server {
    address: ServerAddress,
    network: Network,
    tls: TlsConnector,
    common_height: Arc<AtomicI64>,
    patience: Duration,
    slow: Duration,
    /// Held while a connection is made, so that only one is.
    connecting: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    seats: Semaphore,
    /// Open connections for the next long questions.
    spare: Mutex<Vec<Arc<Connection>>>,
}

#[derive(Default)]
struct State {
    connection: Option<Arc<Connection>>,
    /// `None` before the first connection.
    height: Option<i64>,
    /// Why it is left out until a look finds it well again. This can name the server, so it is
    /// only for the log.
    lost: Option<String>,
    /// Until then the others are asked first.
    doubted_until: Option<Instant>,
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

/// Why a transaction did not go out.
#[derive(Debug, PartialEq, Eq)]
pub struct NotSent {
    pub reason: Error,
    /// Two servers refuse it. One alone could refuse everything.
    pub is_refused: bool,
}

/// The whole line that a server answers with.
type Answer = std::result::Result<Vec<u8>, CallError>;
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

/// A place among those who wait for an answer, for as long as somebody does.
struct Place<'a> {
    connection: &'a Connection,
    id: u64,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        if let Some(waiting) = self.connection.waiting.lock().unwrap().as_mut() {
            waiting.remove(&self.id);
        }
    }
}

/// What is read of an answer before it is known who waits for it. The result can be anything, and
/// built up from millions of small pieces it would take a hundred times the memory of its text.
#[derive(Deserialize)]
struct Head {
    id: Option<u64>,
    error: Option<Failure>,
}

#[derive(Deserialize)]
struct Failure {
    code: i64,
    message: String,
}

#[derive(Deserialize)]
struct Body<T> {
    result: T,
}

#[derive(Debug, PartialEq, Eq)]
enum CallError {
    /// The server says no, and so should the others.
    Refused(Error),
    /// It has no such transaction. Another one may have got it already.
    Unknown(Error),
    /// This server cannot answer, another one may.
    Unable(Error),
    /// The connection is of no use any more.
    Lost(Error),
}

impl CallError {
    fn into_inner(self) -> Error {
        match self {
            CallError::Refused(error)
            | CallError::Unknown(error)
            | CallError::Unable(error)
            | CallError::Lost(error) => error,
        }
    }
}

impl From<Failure> for CallError {
    fn from(Failure { code, message }: Failure) -> CallError {
        // Fulcrum: 1 is a bad question, or a transaction that its node does not take, and -32602 a
        // wrong parameter. 2 is any other error of its node, of which -5 says that there is no such
        // transaction. The rest is about the server: its node is away or starting, or it has too
        // much to do.
        let error = in_short(&message);
        match code {
            1 | -32602 => CallError::Refused(error),
            2 if message.contains("'code': -5,") => CallError::Unknown(error),
            _ => CallError::Unable(error),
        }
    }
}

#[derive(Deserialize)]
struct Newest {
    height: u32,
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
    nft: Option<ListedNft>,
}

#[derive(Deserialize)]
struct ListedNft {
    commitment: String,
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
        Electrum::with_patience(servers, network, PATIENCE, SLOW)
    }

    fn with_patience(
        servers: Vec<ServerAddress>,
        network: Network,
        patience: Duration,
        slow: Duration,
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
                slow,
                connecting: tokio::sync::Mutex::default(),
                state: Mutex::default(),
                seats: Semaphore::new(SEATS),
                spare: Mutex::default(),
            })
        };
        let servers: Vec<_> = servers.into_iter().map(server).collect();
        Electrum {
            compared: watch::Sender::new(servers.len() < MIN_COMPARED),
            servers,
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

    /// The same for a request that found no server.
    async fn look_again(&self) {
        let wanted = Instant::now();
        let mut looked = self.looked.lock().await;
        // Many of them can come at once, and one look does for all. While nobody is there, the
        // next look has to wait a little.
        let is_enough = looked.as_ref().is_some_and(|look| {
            look.ended > wanted || !look.found_one && look.ended.elapsed() < self.patience / 2
        });
        if !is_enough {
            self.look_at_all(&mut looked).await;
        }
    }

    async fn look_at_all(&self, looked: &mut Option<Look>) {
        let is_first = !*self.compared.borrow();
        let heights = Mutex::new(Vec::new());
        let compare = || {
            if let Some(height) = common_height(heights.lock().unwrap().clone()) {
                self.common_height.store(height, Ordering::Relaxed);
                self.compared.send_replace(true);
            }
        };
        let look = async |server: &Server| {
            if let Some(height) = server.look().await {
                heights.lock().unwrap().push(height);
                // Requests wait for the first comparison, so it does not wait for the last server.
                if is_first {
                    compare();
                }
            }
        };
        all(self.servers.iter().map(|server| look(server))).await;
        compare();
        self.compared.send_replace(true);
        self.servers.iter().for_each(|server| server.tell());
        *looked = Some(Look {
            ended: Instant::now(),
            found_one: self.servers().answering > 0,
        });
    }

    /// Waits at the start until it is known which servers are behind.
    async fn compared(&self) {
        let mut compared = self.compared.subscribe();
        if !*compared.borrow_and_update() {
            tokio::select! {
                _ = compared.changed() => {}
                () = self.look_again() => {}
            }
        }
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

    /// Anybody can get to read this. What is wrong with each of them is in the log.
    fn nobody_answers(&self) -> Error {
        let is_behind = |server: &Arc<Server>| matches!(server.trouble(), Some(Trouble::Behind(_)));
        Error::new(if self.servers.iter().any(is_behind) {
            "No chain server that is up to date answers."
        } else {
            "No chain server answers."
        })
    }

    /// Those that are not lost, with the doubted ones at the end.
    fn there(&self) -> Vec<Arc<Server>> {
        let there = self.servers.iter().filter(|s| s.state().lost.is_none());
        let mut servers: Vec<_> = there.cloned().collect();
        servers.sort_by_key(|server| server.is_doubted());
        servers
    }

    /// The answer of the first server that has one.
    pub async fn request<T: DeserializeOwned>(&self, method: &str, parameters: Value) -> Result<T> {
        self.request_and_check(method, parameters, Ok).await
    }

    /// The same for an answer that can be checked. When it is wrong, the next server is asked, and
    /// also when a server refuses: one alone could refuse everything.
    async fn request_and_check<A: DeserializeOwned, T>(
        &self,
        method: &str,
        parameters: Value,
        check: impl Fn(A) -> Result<T>,
    ) -> Result<T> {
        self.compared().await;
        let started = Instant::now();
        let mut refused: Option<(Arc<Server>, CallError)> = None;
        let mut unable = None;
        for has_looked in [false, true] {
            let hear = |server: &Arc<Server>, answer| match answer {
                Ok(result) => {
                    if let Some((other, CallError::Refused(reason))) = &refused {
                        other.doubt(&format!(
                            "another one answers {method}, but it says: {reason}"
                        ));
                    }
                    Some(Ok(result))
                }
                Err(error @ (CallError::Refused(_) | CallError::Unknown(_))) => {
                    let first = refused.replace((server.clone(), error));
                    first.map(|(_, error)| Err(error.into_inner()))
                }
                Err(CallError::Unable(error)) => {
                    unable.get_or_insert(error);
                    None
                }
                Err(CallError::Lost(_)) => None,
            };
            let asking = self.ask_around(started, method, &parameters, &check, hear);
            if let Some(answer) = asking.await {
                return answer;
            }
            let is_late = started.elapsed() > 2 * self.patience;
            if refused.is_some() || unable.is_some() || is_late || has_looked {
                break;
            }
            self.look_again().await;
        }
        let refused = refused.map(|(_, error)| error.into_inner());
        Err(refused.or(unable).unwrap_or_else(|| self.nobody_answers()))
    }

    /// Asks one server after the other until `hear` makes something of their answers. When that
    /// takes too long, or nobody is left, there is nothing.
    async fn ask_around<A: DeserializeOwned, T, R>(
        &self,
        started: Instant,
        method: &str,
        parameters: &Value,
        check: &impl Fn(A) -> Result<T>,
        mut hear: impl FnMut(&Arc<Server>, std::result::Result<T, CallError>) -> Option<R>,
    ) -> Option<R> {
        for server in self.there().iter().filter(|server| server.is_well()) {
            let answer = server.answer(method, parameters, check).await;
            let heard = hear(server, answer);
            if heard.is_some() || started.elapsed() > 2 * self.patience {
                return heard;
            }
        }
        None
    }

    /// Gives a transaction to three servers at once, and to another one for each of these that
    /// cannot take it. It is sent when one of them has it.
    pub async fn broadcast(
        &self,
        txid: &str,
        transaction_hex: &str,
    ) -> std::result::Result<(), NotSent> {
        let nobody = || NotSent {
            reason: self.nobody_answers(),
            is_refused: false,
        };
        let sending = async {
            self.compared().await;
            let parameters = json!([transaction_hex]);
            for has_looked in [false, true] {
                let servers = self.there().into_iter();
                let (well, behind) = servers.partition(|server| server.is_well());
                // One that is behind can still pass a transaction on. But it may take one that the
                // others refuse for good reason, so it is asked when they say nothing.
                for servers in [well, behind] {
                    if let Some(answer) = give_to(servers, txid, &parameters).await {
                        return answer;
                    }
                }
                if !has_looked {
                    self.look_again().await;
                }
            }
            Err(nobody())
        };
        // Time for a server that says nothing at all and for a look at the others after it.
        let sent = timeout(3 * self.patience, sending).await;
        sent.unwrap_or_else(|_| Err(nobody()))
    }

    pub async fn transaction(&self, txid: &str) -> Result<Transaction> {
        let check = |hex: String| transaction_with(txid, &hex);
        self.request_and_check(GET_TRANSACTION, json!([txid]), check)
            .await
    }

    /// Whether the network has the transaction. One server alone could have made it up, so two
    /// have to say the same as long as there are two.
    pub async fn has(&self, txid: &str) -> Result<bool> {
        let check = |hex: String| transaction_with(txid, &hex);
        let (mut yes, mut no) = (0, 0);
        let count = |_: &Arc<Server>, answer| {
            match answer {
                Ok(_) => yes += 1,
                Err(CallError::Refused(_) | CallError::Unknown(_)) => no += 1,
                Err(CallError::Unable(_) | CallError::Lost(_)) => {}
            }
            (yes == 2 || no == 2).then_some(())
        };
        self.compared().await;
        let parameters = json!([txid]);
        self.ask_around(Instant::now(), GET_TRANSACTION, &parameters, &check, count)
            .await;
        if yes + no == 0 {
            return Err(self.nobody_answers());
        }
        Ok(yes > no)
    }

    /// Whether the coin is there and nobody has spent it, also in no transaction without a block.
    pub async fn is_unspent(&self, txid: &str, vout: u32) -> Result<bool> {
        let coin: Option<IgnoredAny> = self
            .request("blockchain.utxo.get_info", json!([txid, vout]))
            .await?;
        Ok(coin.is_some())
    }

    /// Whether the script has any coins. Unlike the list of them this is a short answer.
    pub async fn has_coins(&self, locking_bytecode: &[u8]) -> Result<bool> {
        #[derive(Deserialize)]
        struct Balance {
            confirmed: i64,
            unconfirmed: i64,
        }
        let parameters = json!([script_hash(locking_bytecode), "include_tokens"]);
        let method = "blockchain.scripthash.get_balance";
        let Balance {
            confirmed,
            unconfirmed,
        } = self.request(method, parameters).await?;
        Ok(confirmed.saturating_add(unconfirmed) > 0)
    }

    pub async fn utxos(&self, locking_bytecode: &[u8]) -> Result<Vec<Utxo>> {
        let check = |coins: Vec<Unspent>| {
            let coins = coins.into_iter().map(|coin| {
                if !(0..=MAX_SATOSHIS).contains(&coin.value) {
                    bail!("no coin can have {} satoshis", coin.value);
                }
                let (token, nft) = match coin.token_data {
                    Some(TokenData { held, nft }) => {
                        let nft = nft.map(|ListedNft { commitment }| Nft {
                            category: held.category.clone(),
                            commitment_hex: commitment,
                        });
                        (Some(held), nft)
                    }
                    None => (None, None),
                };
                Ok(Utxo {
                    txid: coin.tx_hash,
                    vout: coin.tx_pos,
                    satoshis: coin.value,
                    height: coin.height,
                    // An NFT alone comes with an amount of 0.
                    token: token.filter(|token| token.amount > 0),
                    nft,
                })
            });
            coins.collect()
        };
        let parameters = json!([script_hash(locking_bytecode), "include_tokens"]);
        self.request_and_check(LIST_COINS, parameters, check).await
    }

    /// Every transaction that pays or spends the script.
    pub async fn history(&self, locking_bytecode: &[u8]) -> Result<Vec<HistoryItem>> {
        let parameters = json!([script_hash(locking_bytecode)]);
        self.request(LIST_HISTORY, parameters).await
    }

    pub async fn tip(&self) -> Result<Tip> {
        #[derive(Deserialize)]
        struct Headers {
            hex: String,
        }
        let Newest { height } = self
            .request("blockchain.headers.get_tip", json!([]))
            .await?;
        let first = height.saturating_sub(10);
        let count = height - first + 1;
        let median_time_past = self
            .request_and_check(
                "blockchain.block.headers",
                json!([first, count]),
                |Headers { hex }| median_header_time(&hex, count as usize),
            )
            .await?;
        Ok(Tip {
            height: height.into(),
            median_time_past,
        })
    }
}

fn transaction_with(txid: &str, hex: &str) -> Result<Transaction> {
    let transaction = Transaction::decode_hex(hex)?;
    if transaction.txid() != txid {
        bail!("it is another transaction");
    }
    Ok(transaction)
}

/// The height that at least half of them have. A few servers that are stuck, or that claim blocks
/// nobody else has, do not move it.
fn common_height(mut heights: Vec<i64>) -> Option<i64> {
    heights.sort_unstable();
    (heights.len() >= MIN_COMPARED).then(|| heights[heights.len() / 2])
}

/// Gives a transaction to the first three and says what came of it, or `None` when nobody could
/// take it. Of several refusals the one of the first server counts.
async fn give_to(
    servers: Vec<Arc<Server>>,
    txid: &str,
    parameters: &Value,
) -> Option<std::result::Result<(), NotSent>> {
    let mut servers = servers.into_iter().enumerate();
    let mut sending = JoinSet::new();
    let mut send_to_next = |sending: &mut JoinSet<_>| {
        if let Some((place, server)) = servers.next() {
            let (txid, parameters) = (txid.to_string(), parameters.clone());
            sending.spawn(async move { (place, server.send(&txid, &parameters).await) });
        }
    };
    for _ in 0..SEND_TO {
        send_to_next(&mut sending);
    }
    let mut refusals = Vec::new();
    while let Some(sent) = sending.join_next().await {
        match sent.expect("sending does not panic") {
            (_, Ok(())) => {
                // The others go on by themselves.
                sending.detach_all();
                return Some(Ok(()));
            }
            (place, Err(CallError::Refused(error))) => refusals.push((place, error)),
            _ => send_to_next(&mut sending),
        }
    }
    let is_refused = refusals.len() > 1;
    let (_, reason) = refusals.into_iter().min_by_key(|(place, _)| *place)?;
    Some(Err(NotSent { reason, is_refused }))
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

    fn is_doubted(&self) -> bool {
        let until = self.state().doubted_until;
        until.is_some_and(|until| Instant::now() < until)
    }

    /// Has the others asked first for a while.
    fn doubt(&self, reason: &str) {
        if !self.is_doubted() {
            eprintln!("Chain server {} is asked last: {reason}", self.address);
        }
        self.state().doubted_until = Some(Instant::now() + DOUBTED_FOR);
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
            .ask(&connection, "blockchain.headers.get_tip", &json!([]), &Ok)
            .await;
        match newest {
            Ok(Newest { height }) => {
                self.state().height = Some(height.into());
                Some(height.into())
            }
            Err(error) => {
                self.lose(&connection, &error.into_inner().to_string());
                None
            }
        }
    }

    /// The open connection, or a new one.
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
        let met = timeout(self.patience, self.meet()).await;
        let opened = match met.unwrap_or_else(|_| bail!("no connection in time")) {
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

    async fn connect(&self) -> Result<Connection> {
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
        let version = json!(["OPTN Hedge", PROTOCOL_VERSION]);
        let ready = connection.ask::<IgnoredAny>("server.version", version);
        ready.await.map_err(CallError::into_inner)?;
        Ok(connection)
    }

    /// Connects and gives its height, if it is a server of this network.
    async fn meet(&self) -> Result<(Connection, i64)> {
        let connection = self.connect().await?;
        let (height, id) = checkpoint(self.network);
        let header = connection.ask::<String>("blockchain.block.header", json!([height]));
        // A server that is not that far yet refuses.
        if !header.await.is_ok_and(|header| block_id(&header) == id) {
            bail!("no server of {}", self.network.as_str());
        }
        let newest = connection.ask("blockchain.headers.get_tip", json!([]));
        let Newest { height } = newest.await.map_err(CallError::into_inner)?;
        Ok((connection, height.into()))
    }

    async fn ask<A: DeserializeOwned, T>(
        &self,
        connection: &Arc<Connection>,
        method: &str,
        parameters: &Value,
        check: &impl Fn(A) -> Result<T>,
    ) -> std::result::Result<T, CallError> {
        let asked = Instant::now();
        let answer = timeout(self.patience, connection.call(method, parameters)).await;
        let is_long = matches!(&answer, Ok(Ok(line)) if line.len() > LONG_ANSWER_BYTES);
        if asked.elapsed() > self.slow && !is_long {
            self.doubt(&format!("{method} took {:.1?}", asked.elapsed()));
        }
        let lost = match answer {
            Ok(Err(CallError::Lost(error))) => error,
            Ok(answer) => {
                let checked = result_of(&answer?).and_then(check);
                return checked.map_err(|error| {
                    self.doubt(&format!("wrong answer to {method}: {error}"));
                    CallError::Unable(Error::new(format!("Unexpected answer to {method}.")))
                });
            }
            Err(_) => {
                let late = Error::new("The chain server does not answer in time.");
                // One hard question does not make a bad server, but a dead one answers none.
                let no_parameters = json!([]);
                let ping = connection.call("server.ping", &no_parameters);
                if matches!(timeout(self.patience / 2, ping).await, Ok(Ok(_))) {
                    return Err(CallError::Unable(late));
                }
                late
            }
        };
        self.lose(connection, &lost.to_string());
        Err(CallError::Lost(lost))
    }

    /// Its answer to a question about the chain, for which it has to be up to date.
    async fn answer<A: DeserializeOwned, T>(
        &self,
        method: &str,
        parameters: &Value,
        check: &impl Fn(A) -> Result<T>,
    ) -> std::result::Result<T, CallError> {
        let connection = self.open(false).await?;
        // A new connection can show that it has fallen behind.
        if let Some(trouble) = self.trouble() {
            return Err(CallError::Lost(Error::new(trouble.to_string())));
        }
        if LONG_QUESTIONS.contains(&method) {
            return self.ask_alone(method, parameters, check).await;
        }
        self.ask(&connection, method, parameters, check).await
    }

    /// Its answer on a connection that has no other question meanwhile.
    async fn ask_alone<A: DeserializeOwned, T>(
        &self,
        method: &str,
        parameters: &Value,
        check: &impl Fn(A) -> Result<T>,
    ) -> std::result::Result<T, CallError> {
        let Ok(_seat) = timeout(self.patience, self.seats.acquire()).await else {
            let error = Error::new("The chain server has too much to do.");
            return Err(CallError::Unable(error));
        };
        let spare = {
            let mut spare = self.spare.lock().unwrap();
            spare.retain(|connection| connection.is_open());
            spare.pop()
        };
        let connection = match spare {
            Some(connection) => connection,
            None => {
                let connected = timeout(self.patience, self.connect()).await;
                let connected = connected.unwrap_or_else(|_| bail!("nothing in time"));
                Arc::new(connected.map_err(|error| {
                    self.doubt(&format!("no other connection to it: {error}"));
                    CallError::Lost(error)
                })?)
            }
        };
        let answer = self.ask(&connection, method, parameters, check).await;
        if let Err(CallError::Lost(error)) = &answer {
            self.doubt(&format!("no answer to {method}: {error}"));
        }
        if connection.is_open() {
            self.spare.lock().unwrap().push(connection);
        }
        answer
    }

    async fn send(&self, txid: &str, parameters: &Value) -> std::result::Result<(), CallError> {
        let connection = self.open(false).await?;
        let check = |id: String| {
            if id != txid {
                bail!("it is another transaction");
            }
            Ok(())
        };
        let method = "blockchain.transaction.broadcast";
        self.ask(&connection, method, parameters, &check).await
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

    async fn call(&self, method: &str, parameters: &Value) -> Answer {
        let closed = || CallError::Lost(Error::new("the connection was closed"));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        match self.waiting.lock().unwrap().as_mut() {
            Some(waiting) => waiting.insert(id, sender),
            None => return Err(closed()),
        };
        let _place = Place {
            connection: self,
            id,
        };
        let mut request =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": parameters}).to_string();
        request.push('\n');
        if self.requests.send(request).is_err() {
            return Err(closed());
        }
        receiver.await.unwrap_or_else(|_| Err(closed()))
    }

    async fn ask<T: DeserializeOwned>(
        &self,
        method: &str,
        parameters: Value,
    ) -> std::result::Result<T, CallError> {
        let answer = self.call(method, &parameters).await?;
        result_of(&answer).map_err(CallError::Unable)
    }
}

fn result_of<T: DeserializeOwned>(answer: &[u8]) -> Result<T> {
    match serde_json::from_slice(answer) {
        Ok(Body { result }) => Ok(result),
        // This can quote the answer.
        Err(error) => Err(in_short(&error.to_string())),
    }
}

/// An error in the words of a server, which can be as many as it likes.
pub fn in_short(words: &str) -> Error {
    Error::new(words.chars().take(MAX_TEXT).collect::<String>())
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
    let mut unasked = 0;
    while unasked < MAX_UNASKED {
        let mut line = Vec::new();
        let mut answer = (&mut reader).take(MAX_ANSWER_BYTES);
        if answer.read_until(b'\n', &mut line).await.is_err() {
            break;
        }
        if line.last() != Some(&b'\n') {
            if line.len() as u64 == MAX_ANSWER_BYTES {
                let all = waiting.lock().unwrap().take();
                for receiver in all.into_iter().flat_map(HashMap::into_values) {
                    let _ = receiver.send(Err(CallError::Refused(Error::new(TOO_LONG))));
                }
            }
            break;
        }
        let Ok(Head { id, error }) = serde_json::from_slice(&line) else {
            break;
        };
        let answer = match error {
            Some(error) => Err(error.into()),
            None => Ok(line),
        };
        let receiver = id.and_then(|id| waiting.lock().unwrap().as_mut()?.remove(&id));
        match receiver {
            Some(receiver) => {
                unasked = 0;
                // Nobody listens any more when the request was given up just now.
                let _ = receiver.send(answer);
            }
            None => unasked += 1,
        }
    }
    // Dropping the senders tells every request that is still waiting.
    waiting.lock().unwrap().take();
}

/// Median time of so many raw 80-byte block headers in a row.
fn median_header_time(headers_hex: &str, count: usize) -> Result<i64> {
    let bytes = hex::decode(headers_hex).unwrap_or_default();
    let (headers, rest) = bytes.as_chunks::<80>();
    if headers.len() != count || headers.is_empty() || !rest.is_empty() {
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
pub(crate) mod tests {
    use super::*;
    use crate::chain::Chain;
    use crate::testing::payment;
    use tokio::net::TcpListener;

    /// The header of the checkpoint on chipnet.
    pub const CHECKPOINT: &str = "00000020ee37932c365869a608a1dffbb0f6e4d3f7a01a6a5700aa079a13000000000000dfb14abe76eb9a293a28f9ce60b0bcc5e78a53c381fb1849d2ae2e56579bac61e4242e6bffff001db81b9213";
    /// The first block of chipnet, which testnet 4 has as well.
    const GENESIS: &str = "0100000000000000000000000000000000000000000000000000000000000000000000003ba3edfd7a7b12b27ac72c3e67768f617fc81bc3888a51323a9fb8aa4b1e5e4af1a93c5fffff001d01d3cd06";
    const HEADER: &str = "blockchain.block.header";
    const TIP: &str = "blockchain.headers.get_tip";
    const SEND: &str = "blockchain.transaction.broadcast";
    /// Longer than anything on this computer takes.
    const LONG: Duration = Duration::from_secs(20);

    #[derive(Clone)]
    enum Reply {
        Result(Value),
        Error(i64, &'static str),
        /// A line of so many bytes.
        Long(u64),
        /// So many coins in one line, of which the second half comes when the server may go on.
        /// Like Fulcrum it hangs up on whoever asks something else meanwhile.
        Coins(usize),
        /// After so many milliseconds.
        Late(u64, Value),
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
        goes_on: watch::Sender<bool>,
    }

    impl TestServer {
        async fn start() -> TestServer {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (is_away, away) = watch::channel(false);
            let (goes_on, may_go_on) = watch::channel(false);
            let server = TestServer {
                address: ServerAddress::parse(&format!("127.0.0.1:{port}:tcp")).unwrap(),
                replies: Arc::default(),
                asked: Arc::default(),
                is_away,
                goes_on,
            };
            server.at_height(1_000);
            let (replies, asked) = (server.replies.clone(), server.asked.clone());
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let (replies, asked) = (replies.clone(), asked.clone());
                    let (mut away, mut may_go_on) = (away.clone(), may_go_on.clone());
                    let talk = async move {
                        let (reader, mut writer) = stream.into_split();
                        let mut lines = BufReader::new(reader).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            let request: Value = serde_json::from_str(&line).unwrap();
                            let method = request["method"].as_str().unwrap();
                            asked.lock().unwrap().push(method.to_string());
                            let reply = replies.lock().unwrap().get(method).cloned();
                            let usual = match (method, request["params"][0].as_u64()) {
                                (HEADER, Some(390_000)) => json!(CHECKPOINT),
                                (HEADER, _) => json!(GENESIS),
                                _ => json!([port, method]),
                            };
                            let id = &request["id"];
                            let answer = match reply.unwrap_or(Reply::Result(usual)) {
                                Reply::Result(result) => json!({"id": id, "result": result}),
                                Reply::Long(length) => {
                                    let rest =
                                        json!({"id": id, "result": ""}).to_string().len() + 1;
                                    json!({"id": id, "result": "x".repeat(length as usize - rest)})
                                }
                                Reply::Coins(count) => {
                                    let coin = r#"{"tx_hash":"","tx_pos":0,"value":1,"height":1}"#;
                                    let coins = vec![coin; count].join(",");
                                    let line = format!("{{\"id\":{id},\"result\":[{coins}]}}\n");
                                    let (start, rest) = line.split_at(line.len() / 2);
                                    writer.write_all(start.as_bytes()).await.unwrap();
                                    tokio::select! {
                                        _ = lines.next_line() => return,
                                        _ = may_go_on.wait_for(|may| *may) => {}
                                    }
                                    let _ = writer.write_all(rest.as_bytes()).await;
                                    continue;
                                }
                                Reply::Late(milliseconds, result) => {
                                    tokio::time::sleep(Duration::from_millis(milliseconds)).await;
                                    json!({"id": id, "result": result})
                                }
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
        Electrum::with_patience(addresses.collect(), Network::Chipnet, LONG, LONG)
    }

    /// Gives up soon, for tests in which a server says nothing.
    fn impatient(servers: &[TestServer]) -> Electrum {
        let addresses = servers.iter().map(|server| server.address.clone());
        let [patience, slow] = [1_000, 700].map(Duration::from_millis);
        Electrum::with_patience(addresses.collect(), Network::Chipnet, patience, slow)
    }

    /// Sends a transaction, and says why it did not go out.
    async fn give(electrum: &Electrum) -> Result<()> {
        let sent = electrum.broadcast("id", "00").await;
        sent.map_err(|not_sent| not_sent.reason)
    }

    async fn until(is_so: impl Fn() -> bool) {
        while !is_so() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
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
        assert_eq!(median_header_time(&headers, 5), Ok(5));
        assert_eq!(median_header_time(&header(8), 1), Ok(8));
        assert!(median_header_time("", 0).is_err());
        assert!(median_header_time(&headers, 4).is_err());
        assert!(median_header_time(&headers, 6).is_err());
        assert!(median_header_time(&headers[2..], 4).is_err());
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
        assert!(electrum.servers[0].is_well());
        electrum.servers[0].state().doubted_until = None;
        assert_eq!(ask(&electrum, "a").await, Ok(first));
        servers[0].on("server.ping", Reply::Silence);
        servers[0].asked.lock().unwrap().clear();
        let later = async |wait| {
            tokio::time::sleep(wait).await;
            ask(&electrum, "slow").await
        };
        // Another one on this connection does not wait for its own time to run out.
        let waiting = [Duration::ZERO, electrum.patience * 3 / 4].into_iter();
        assert_eq!(all(waiting.map(later)).await, [Ok(second), Ok(second)]);
        assert_eq!(servers[0].asked("server.ping"), 1);
        assert!(!electrum.servers[0].is_well());
        // Also when it is there again, the other one is asked first for a while.
        for _ in 0..2 {
            assert_eq!(ask(&electrum, "a").await, Ok(second));
            electrum.look().await;
            assert!(electrum.servers[0].is_well());
        }
        assert_eq!(servers[0].asked("a"), 0);
    }

    #[tokio::test]
    async fn a_server_that_is_slow_is_asked_after_the_others() {
        let servers = start::<2>().await;
        let electrum = impatient(&servers);
        let [first, second] = servers.each_ref().map(TestServer::port);
        servers[0].on("fast", Reply::Late(20, json!([first, "fast"])));
        servers[0].on("slow", Reply::Late(720, json!([first, "slow"])));
        for method in ["fast", "slow"] {
            assert_eq!(ask(&electrum, method).await, Ok(first), "{method}");
        }
        assert_eq!(ask(&electrum, "slow").await, Ok(second));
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
        assert_eq!(
            error,
            Error::new("The chain server does not answer in time.")
        );
        assert_eq!(servers.each_ref().map(|s| s.asked("slow")), [1, 1, 0]);
        assert_eq!(electrum.servers().answering, 3);
    }

    #[tokio::test]
    async fn a_server_that_let_a_question_time_out_is_asked_after_the_others() {
        let servers = start::<4>().await;
        let electrum = impatient(&servers);
        electrum.look().await;
        let [first, _, third, _] = servers.each_ref().map(TestServer::port);
        servers[..2]
            .iter()
            .for_each(|server| server.on("slow", Reply::Silence));
        assert!(ask(&electrum, "slow").await.is_err());
        // So this happens once, and not to everybody.
        for method in ["slow", "a", "slow"] {
            assert_eq!(ask(&electrum, method).await, Ok(third), "{method}");
        }
        assert_eq!(servers.each_ref().map(|s| s.asked("slow")), [1, 1, 2, 0]);
        assert_eq!(electrum.servers().answering, 4);
        // It is better than none.
        servers[2..].iter().for_each(|server| server.is_away(true));
        electrum.look().await;
        assert_eq!(ask(&electrum, "a").await, Ok(first));
        // And it gets another chance.
        servers[2..].iter().for_each(|server| server.is_away(false));
        electrum.look().await;
        assert_eq!(ask(&electrum, "a").await, Ok(third));
        electrum.servers[0].state().doubted_until = Some(Instant::now());
        assert_eq!(ask(&electrum, "a").await, Ok(first));
    }

    #[tokio::test]
    async fn a_question_that_was_given_up_leaves_nothing_behind() {
        let servers = start::<1>().await;
        let electrum = impatient(&servers);
        servers[0].on("slow", Reply::Silence);
        assert!(ask(&electrum, "slow").await.is_err());
        let connection = servers_connection(&electrum, 0);
        let waiting = || connection.waiting.lock().unwrap().as_ref().unwrap().len();
        assert_eq!(waiting(), 0);
        let mut left = Box::pin(ask(&electrum, "slow"));
        std::future::poll_fn(|context| {
            assert!(std::future::Future::poll(left.as_mut(), context).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert_eq!(waiting(), 1);
        drop(left);
        assert_eq!(waiting(), 0);
    }

    #[tokio::test]
    async fn a_dropped_connection_is_made_again_at_once() {
        let servers = start::<1>().await;
        let electrum = electrum(&servers);
        electrum.look().await;
        servers[0].on("hang up", Reply::HangUp);
        assert!(ask(&electrum, "hang up").await.is_err());
        assert_eq!(ask(&electrum, "a").await, Ok(servers[0].port()));
        // Everybody who misses it waits for the same look.
        electrum.servers[0].state().lost = Some("gone".into());
        electrum.servers[0].state().connection = None;
        servers[0].asked.lock().unwrap().clear();
        let answers = all(["a", "b", "c"].into_iter().map(|m| ask(&electrum, m))).await;
        assert_eq!(answers, [(); 3].map(|()| Ok(servers[0].port())));
        // Once when it connects and once by the look.
        assert_eq!(servers[0].asked(TIP), 2);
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
    async fn a_height_that_cannot_be_is_none() {
        let servers = start::<4>().await;
        let electrum = electrum(&servers);
        let highest = i64::from(u32::MAX);
        for (height, is_one) in [
            (json!(highest), true),
            (json!(highest + 1), false),
            (json!(1_000), true),
            (json!(-1), false),
            (json!(i64::MIN), false),
            (json!("1000"), false),
            (Value::Null, false),
        ] {
            servers[0].on(TIP, Reply::Result(json!({"height": height})));
            electrum.look().await;
            assert_eq!(electrum.servers[0].is_well(), is_one, "{height}");
            assert_eq!(electrum.servers().answering, 3 + usize::from(is_one));
            // A new connection asks for it as well.
            let alone = self::electrum(&servers[..1]);
            assert_eq!(ask(&alone, "a").await.is_ok(), is_one, "{height}");
        }
    }

    #[tokio::test]
    async fn at_the_start_nobody_is_asked_before_three_were_compared() {
        let servers = start::<4>().await;
        let [first, second, ..] = servers.each_ref().map(TestServer::port);
        servers[0].at_height(998);
        servers[3].on("server.version", Reply::Silence);
        // This does not take as long as the last one is waited for.
        let started = Instant::now();
        assert_eq!(ask(&electrum(&servers), "a").await, Ok(second));
        servers[..3]
            .iter()
            .for_each(|s| s.on(SEND, Reply::Result(json!("id"))));
        assert_eq!(electrum(&servers).broadcast("id", "00").await, Ok(()));
        assert!(started.elapsed() < LONG / 2);
        assert_eq!((servers[0].asked("a"), servers[0].asked(SEND)), (0, 0));
        // With two that answer there is nothing to compare, and it goes on without.
        servers[2].is_away(true);
        assert_eq!(ask(&impatient(&servers), "a").await, Ok(first));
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
        // One of another network, and one that is not that far.
        servers[0].on(HEADER, Reply::Result(json!(GENESIS)));
        servers[1].on(HEADER, Reply::Error(1, "Invalid height"));
        assert_eq!(ask(&electrum, "a").await, Ok(servers[2].port()));
        electrum.look().await;
        assert_eq!(ask(&electrum, "a").await, Ok(servers[2].port()));
        assert_eq!((servers[0].asked("a"), servers[1].asked("a")), (0, 0));
        let lost = |electrum: &Electrum| electrum.servers[0].state().lost.clone();
        assert_eq!(lost(&electrum).unwrap(), "no server of chipnet");
        let on_mainnet = Electrum::with_patience(
            vec![servers[2].address.clone()],
            Network::Mainnet,
            LONG,
            LONG,
        );
        assert!(ask(&on_mainnet, "a").await.is_err());
        assert_eq!(lost(&on_mainnet).unwrap(), "no server of mainnet");
    }

    #[tokio::test]
    async fn a_refusal_counts_when_a_second_server_refuses_too() {
        let servers = start::<4>().await;
        let electrum = electrum(&servers);
        let [_, second, ..] = servers.each_ref().map(TestServer::port);
        let unknown = "daemon error: DaemonError({'code': -5, 'message': 'No such transaction'})";
        for (code, refusal, is_doubted) in
            [(1, "no", true), (-32602, "no", true), (2, unknown, false)]
        {
            servers[0].on("a", Reply::Error(code, refusal));
            servers[1].on("a", Reply::Error(1, "not here either"));
            let refused = ask(&electrum, "a").await;
            assert_eq!(refused, Err(Error::new(refusal)), "{code}");
            assert!(!electrum.servers[0].is_doubted(), "{code}");
            // A server can miss a transaction for a moment, but it cannot refuse what others answer.
            servers[1].on("a", Reply::Result(json!([second, "a"])));
            assert_eq!(ask(&electrum, "a").await, Ok(second), "{code}");
            assert_eq!(electrum.servers[0].is_doubted(), is_doubted, "{code}");
            electrum.servers[0].state().doubted_until = None;
        }
        assert_eq!(servers[2].asked("a") + servers[3].asked("a"), 0);
        // There is nobody else to ask.
        servers[1..].iter().for_each(|server| server.is_away(true));
        electrum.look().await;
        assert_eq!(ask(&electrum, "a").await, Err(Error::new(unknown)));
    }

    #[tokio::test]
    async fn a_server_in_trouble_passes_the_question_on() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        let [_, second] = servers.each_ref().map(TestServer::port);
        let starting =
            "daemon error: DaemonError({'code': -28, 'message': 'Loading block index...'})";
        let away = [3, 4, -32601, -32603].map(|code| (code, "my node is away"));
        for (code, trouble) in away.into_iter().chain([(2, starting), (2, "no")]) {
            servers[0].on("a", Reply::Error(code, trouble));
            assert_eq!(ask(&electrum, "a").await, Ok(second), "{code} {trouble}");
        }
        servers[0].on("a", Reply::Result(json!("nonsense")));
        assert_eq!(ask(&electrum, "a").await, Ok(second));
        // When nobody can answer, whoever was asked first says why.
        servers[1].on("a", Reply::Result(json!({"a": "nonsense"})));
        let error = ask(&electrum, "a").await.unwrap_err();
        assert_eq!(error, Error::new("Unexpected answer to a."));
        servers[1].on("a", Reply::Error(4, "too much to do"));
        electrum.servers[1].state().doubted_until = None;
        let error = ask(&electrum, "a").await.unwrap_err();
        assert_eq!(error, Error::new("too much to do"));
    }

    #[tokio::test]
    async fn an_answer_that_is_too_long_costs_nobody_else_anything() {
        let servers = start::<3>().await;
        let electrum = electrum(&servers);
        electrum.look().await;
        let connection = servers_connection(&electrum, 0);
        let list = || electrum.request::<String>(LIST_COINS, json!([]));
        servers[0].on(LIST_COINS, Reply::Long(MAX_ANSWER_BYTES));
        let answer = list().await.unwrap();
        assert!(answer.len() as u64 > MAX_ANSWER_BYTES - 100);
        let asked = || servers.each_ref().map(|server| server.asked(LIST_COINS));
        assert_eq!(asked(), [1, 0, 0]);
        for server in &servers {
            server.on(LIST_COINS, Reply::Long(MAX_ANSWER_BYTES + 1));
        }
        let (long, short) = tokio::join!(list(), ask(&electrum, "a"));
        assert_eq!(long, Err(Error::new(TOO_LONG)));
        assert_eq!(short, Ok(servers[0].port()));
        assert_eq!(asked(), [2, 1, 0]);
        assert!(Arc::ptr_eq(&connection, &servers_connection(&electrum, 0)));
        assert_eq!(electrum.servers().answering, 3);
    }

    #[tokio::test]
    async fn each_long_answer_has_a_connection_to_itself() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        electrum.look().await;
        servers[0].on(LIST_COINS, Reply::Coins(9));
        let asked = || servers[0].asked(LIST_COINS);
        let connections = || servers[0].asked("server.version");
        let list = async || electrum.utxos(&[]).await.map(|coins| coins.len());
        assert_eq!(connections(), 1);
        let meanwhile = async {
            until(|| asked() == SEATS).await;
            // Nobody waits for them with a short question.
            assert_eq!(ask(&electrum, "a").await, Ok(servers[0].port()));
            assert_eq!((asked(), connections()), (SEATS, 1 + SEATS));
            servers[0].goes_on.send_replace(true);
        };
        let lists = all((0..=SEATS).map(|_| list()));
        let (lists, ()) = tokio::join!(lists, meanwhile);
        assert_eq!(lists, vec![Ok(9); SEATS + 1]);
        // The last one got a connection that was free again, and so does the next.
        assert_eq!(list().await, Ok(9));
        assert_eq!((asked(), connections()), (SEATS + 2, 1 + SEATS));
        assert_eq!(servers[1].asked(LIST_COINS), 0);
    }

    #[tokio::test]
    async fn a_long_answer_may_take_its_time() {
        let servers = start::<1>().await;
        let electrum = impatient(&servers);
        electrum.look().await;
        let server = &electrum.servers[0];
        for (count, is_slow) in [(9, true), (LONG_ANSWER_BYTES / 40, false)] {
            servers[0].goes_on.send_replace(false);
            servers[0].on(LIST_COINS, Reply::Coins(count));
            server.state().doubted_until = None;
            let before = servers[0].asked(LIST_COINS);
            let later = async {
                until(|| servers[0].asked(LIST_COINS) > before).await;
                tokio::time::sleep(server.slow).await;
                servers[0].goes_on.send_replace(true);
            };
            let (coins, ()) = tokio::join!(electrum.utxos(&[]), later);
            assert_eq!(coins.unwrap().len(), count);
            assert_eq!(server.is_doubted(), is_slow, "{count}");
        }
    }

    #[tokio::test]
    async fn a_listed_coin_comes_with_its_tokens() {
        const CATEGORY: &str = "22d2f91c9b52dd81e6bf4b61253e15596feebeff8946c081b295fd8fa31aef18";
        // An NFT in a server's own words, tokens that can be divided, both, and neither.
        let nft = json!({"capability": "mutable", "commitment": "dbc02e6b0000"});
        let listed = [
            json!({"amount": "0", "category": CATEGORY, "nft": nft}),
            json!({"amount": "9223372036854775807", "category": CATEGORY}),
            json!({"amount": "1", "category": CATEGORY, "nft": nft}),
            Value::Null,
        ];
        let listed = listed.map(|token_data| {
            let mut coin = json!({"tx_hash": "aa", "tx_pos": 1, "value": 1_000, "height": 973_000});
            if !token_data.is_null() {
                coin["token_data"] = token_data;
            }
            coin
        });
        let servers = start::<1>().await;
        servers[0].on(LIST_COINS, Reply::Result(json!(listed)));
        let coins = electrum(&servers).utxos(&[]).await.unwrap();
        let read = coins.iter().map(|coin| {
            let of_ours = |category: &String| category == CATEGORY;
            let token = coin.token.as_ref().filter(|token| of_ours(&token.category));
            let nft = coin.nft.as_ref().filter(|nft| of_ours(&nft.category));
            let commitment = nft.map(|nft| nft.commitment_hex.as_str());
            (token.map(|token| token.amount), commitment)
        });
        let commitment = Some("dbc02e6b0000");
        let expected = [
            (None, commitment),
            (Some(i64::MAX), None),
            (Some(1), commitment),
            (None, None),
        ];
        assert_eq!(read.collect::<Vec<_>>(), expected);
        let is_plain = coins.iter().map(Utxo::is_plain);
        assert_eq!(is_plain.collect::<Vec<_>>(), [false, false, false, true]);
    }

    #[tokio::test]
    async fn a_server_that_hangs_up_on_long_questions_is_asked_after_the_others() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        servers[0].on(LIST_COINS, Reply::HangUp);
        servers[1].on(LIST_COINS, Reply::Result(json!([])));
        for _ in 0..3 {
            assert_eq!(electrum.utxos(&[]).await, Ok(vec![]));
        }
        let asked = servers.each_ref().map(|server| server.asked(LIST_COINS));
        assert_eq!(asked, [1, 3]);
        // It still does for everything else when it is the only one.
        servers[1].is_away(true);
        electrum.look().await;
        assert_eq!(ask(&electrum, "a").await, Ok(servers[0].port()));
        assert_eq!(servers[0].asked("server.version"), 2);
    }

    #[tokio::test]
    async fn whoever_talks_without_being_asked_is_hung_up_on() {
        for (count, stays) in [(MAX_UNASKED - 1, true), (MAX_UNASKED, false)] {
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            let connection = Connection::over(tokio::io::split(ours));
            let (reader, mut writer) = tokio::io::split(theirs);
            let parameters = json!([]);
            let mut lines = BufReader::new(reader).lines();
            // Twice, for what is asked for starts the count again.
            for id in 0..2 {
                let answer = connection.call("a", &parameters);
                let talk = async {
                    lines.next_line().await.unwrap();
                    let unasked = json!({"id": 99, "result": 1}).to_string() + "\n";
                    let _ = writer.write_all(unasked.repeat(count).as_bytes()).await;
                    let asked = json!({"id": id, "result": 1}).to_string() + "\n";
                    let _ = writer.write_all(asked.as_bytes()).await;
                };
                let (answer, ()) = tokio::join!(answer, talk);
                assert_eq!(answer.is_ok(), stays, "{count}");
                assert_eq!(connection.is_open(), stays, "{count}");
                if !stays {
                    break;
                }
            }
        }
    }

    #[tokio::test]
    async fn a_transaction_is_there_when_two_servers_have_it() {
        let servers = start::<4>().await;
        let electrum = electrum(&servers);
        electrum.look().await;
        let transaction = payment(&[(vec![0x51], 1)]);
        let txid = transaction.txid();
        let yes = Reply::Result(json!(transaction.encode_hex()));
        let no = Reply::Error(
            2,
            "DaemonError({'code': -5, 'message': 'No such transaction'})",
        );
        let other = payment(&[(vec![0x51], 2)]).encode_hex();
        let trouble = [
            Reply::Error(4, "too much to do"),
            Reply::Result(json!(other)),
        ];
        let [busy, wrong] = &trouble;
        for (replies, expected, asked) in [
            ([&yes, &yes, &no, &no], true, 2),
            ([&no, &no, &yes, &yes], false, 2),
            ([&yes, &no, &yes, &no], true, 3),
            ([&yes, &no, &no, &yes], false, 3),
            ([busy, &yes, wrong, &yes], true, 4),
            ([busy, &yes, wrong, busy], true, 4),
            ([busy, &yes, wrong, &no], false, 4),
        ] {
            for (server, reply) in servers.iter().zip(replies) {
                server.on(GET_TRANSACTION, (*reply).clone());
                server.asked.lock().unwrap().clear();
            }
            let servers_of = electrum.servers.iter();
            servers_of.for_each(|server| server.state().doubted_until = None);
            assert_eq!(electrum.has(&txid).await, Ok(expected));
            let all_asked = servers.iter().map(|server| server.asked(GET_TRANSACTION));
            assert_eq!(all_asked.sum::<usize>(), asked);
        }
        let busy = |server: &TestServer| server.on(GET_TRANSACTION, trouble[0].clone());
        servers.iter().for_each(busy);
        assert!(electrum.has(&txid).await.is_err());
    }

    #[tokio::test]
    async fn a_script_has_coins_when_its_balance_is_not_zero() {
        let servers = start::<1>().await;
        let electrum = electrum(&servers);
        for (confirmed, unconfirmed, expected) in [
            (0, 0, false),
            (0, 1, true),
            (1, 0, true),
            (5, -5, false),
            (5, -4, true),
            (i64::MAX, i64::MAX, true),
            (i64::MIN, i64::MIN, false),
        ] {
            let balance = json!({"confirmed": confirmed, "unconfirmed": unconfirmed});
            servers[0].on("blockchain.scripthash.get_balance", Reply::Result(balance));
            assert_eq!(electrum.has_coins(&[]).await, Ok(expected), "{confirmed}");
        }
    }

    #[tokio::test]
    async fn a_coin_is_there_until_the_server_knows_nothing_about_it() {
        let servers = start::<1>().await;
        let electrum = electrum(&servers);
        for (info, expected) in [(json!({"value": 1}), true), (Value::Null, false)] {
            servers[0].on("blockchain.utxo.get_info", Reply::Result(info));
            assert_eq!(electrum.is_unspent("00", 0).await, Ok(expected));
        }
    }

    #[tokio::test]
    async fn visitors_take_turns_with_long_questions() {
        const INFO: &str = "blockchain.utxo.get_info";
        const BALANCE: &str = "blockchain.scripthash.get_balance";
        let servers = start::<1>().await;
        servers[0].on(INFO, Reply::Silence);
        servers[0].on(LIST_COINS, Reply::Coins(1));
        let balance = json!({"confirmed": 5, "unconfirmed": -4});
        servers[0].on(BALANCE, Reply::Result(balance));
        let chain = Chain::from(electrum(&servers));
        chain.look().await;
        let moment = Duration::from_millis(50);
        let coins = (0..=SEATS).map(|vout| format!("{}:{vout}", "ab".repeat(32)));
        let coins = coins.collect::<Vec<_>>();
        tokio::select! {
            _ = chain.coins(&coins) => unreachable!("nobody answers"),
            () = until(|| servers[0].asked(INFO) == SEATS) => {}
        }
        // A contract waits for those who have a seat now, and not for the others in the queue.
        let ended = Mutex::new(Vec::new());
        let wallets = (0..4 * SEATS)
            .map(|key| vec![key as u8])
            .collect::<Vec<_>>();
        let lists = all(wallets.iter().map(async |script| {
            chain.unspent(std::slice::from_ref(script)).await.unwrap();
            ended.lock().unwrap().push("visitor");
        }));
        let own = async {
            until(|| servers[0].asked(LIST_COINS) == SEATS).await;
            chain.utxos(&[0xff]).await.unwrap();
            ended.lock().unwrap().push("contract");
        };
        let go_on = async {
            until(|| servers[0].asked(LIST_COINS) == SEATS).await;
            tokio::time::sleep(moment).await;
            assert_eq!(servers[0].asked(LIST_COINS), SEATS);
            servers[0].goes_on.send_replace(true);
        };
        tokio::join!(lists, own, go_on);
        let ended = ended.into_inner().unwrap();
        let place = ended.iter().position(|who| *who == "contract").unwrap();
        assert_eq!(ended.len(), 4 * SEATS + 1);
        assert!(place <= 2 * SEATS, "{ended:?}");
    }

    #[tokio::test]
    async fn a_text_of_a_server_is_passed_on_in_short() {
        let servers = start::<1>().await;
        let electrum = electrum(&servers);
        let long: &'static str = "é".repeat(MAX_TEXT + 1).leak();
        servers[0].on("a", Reply::Error(1, long));
        let error = ask(&electrum, "a").await.unwrap_err().to_string();
        assert_eq!(error, "é".repeat(MAX_TEXT));
    }

    #[tokio::test]
    async fn another_transaction_than_the_one_asked_for_is_not_taken() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        let get = "blockchain.transaction.get";
        let transactions = [1, 2].map(|satoshis| payment(&[(vec![0x51], satoshis)]));
        let [wrong, right] = transactions.each_ref();
        servers[0].on(get, Reply::Result(json!(wrong.encode_hex())));
        servers[1].on(get, Reply::Result(json!(right.encode_hex())));
        let answer = electrum.transaction(&right.txid()).await;
        assert_eq!(answer.as_ref(), Ok(right));
        assert_eq!(servers.each_ref().map(|s| s.asked(get)), [1, 1]);
        // From now on the other one is asked first.
        assert_eq!(ask(&electrum, "a").await, Ok(servers[1].port()));
        servers[1].on(get, Reply::Result(json!("no hex")));
        assert!(electrum.transaction(&right.txid()).await.is_err());
    }

    #[tokio::test]
    async fn a_coin_that_cannot_be_and_missing_headers_are_not_taken() {
        let servers = start::<2>().await;
        let list = "blockchain.scripthash.listunspent";
        let coin =
            |value: i64| json!([{"tx_hash": "ab", "tx_pos": 0, "value": value, "height": 0}]);
        servers[1].on(list, Reply::Result(coin(7)));
        for (value, expected) in [
            (MAX_SATOSHIS, MAX_SATOSHIS),
            (MAX_SATOSHIS + 1, 7),
            (0, 0),
            (-1, 7),
        ] {
            servers[0].on(list, Reply::Result(coin(value)));
            let coins = electrum(&servers).utxos(&[0x51]).await.unwrap();
            assert_eq!(coins[0].satoshis, expected, "{value}");
        }

        let headers = "blockchain.block.headers";
        let header = |time: u32| [&[0; 68][..], &time.to_le_bytes(), &[0; 8]].concat();
        let answer =
            |count, time| Reply::Result(json!({"hex": hex::encode(header(time).repeat(count))}));
        servers[1].on(headers, answer(11, 8));
        for (count, expected) in [(10, 8), (11, 5), (12, 8), (0, 8)] {
            servers[0].on(headers, answer(count, 5));
            let tip = electrum(&servers).tip().await.unwrap();
            assert_eq!(
                (tip.height, tip.median_time_past),
                (1_000, expected),
                "{count}"
            );
        }
        // The first block has no ten before it.
        servers[0].at_height(0);
        servers[0].on(headers, answer(1, 5));
        assert_eq!(electrum(&servers).tip().await.unwrap().median_time_past, 5);
    }

    #[tokio::test]
    async fn without_any_server_the_error_says_so_and_not_where_they_are() {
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
        // Anybody can get to read this, so what the connection said is only for the log.
        let gone = Err(Error::new("No chain server answers."));
        assert_eq!(ask(&electrum, "a").await, gone);
        assert_eq!(
            give(&electrum).await,
            Err(Error::new("No chain server answers."))
        );
        // A request looks for itself, but not right after the last look.
        servers[1].is_away(false);
        assert_eq!(ask(&electrum, "a").await, gone);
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
            give(&electrum).await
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
    async fn the_others_get_a_transaction_also_after_the_first_has_it() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        electrum.look().await;
        // This one has to connect first, and by then the other one has answered.
        servers_connection(&electrum, 1).close();
        servers[0].on(SEND, Reply::Result(json!("id")));
        assert_eq!(give(&electrum).await, Ok(()));
        assert_eq!(servers[1].asked(SEND), 0);
        let arrived = timeout(LONG, async {
            while servers[1].asked(SEND) == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        arrived.await.expect("the second gets it as well");
    }

    #[tokio::test]
    async fn a_server_that_is_behind_does_not_overrule_the_others() {
        let servers = start::<3>().await;
        let electrum = electrum(&servers);
        servers[2].at_height(998);
        electrum.look().await;
        // It does not know yet that the coin is spent.
        servers[2].on(SEND, Reply::Result(json!("id")));
        servers[0].on(SEND, Reply::Error(-32603, "my node is away"));
        servers[1].on(SEND, Reply::Error(1, "spent"));
        assert_eq!(give(&electrum).await, Err(Error::new("spent")));
        assert_eq!(servers[2].asked(SEND), 0);
        servers[1].on(SEND, Reply::Error(-32603, "my node is away"));
        assert_eq!(give(&electrum).await, Ok(()));
        assert_eq!(servers[2].asked(SEND), 1);
    }

    #[tokio::test]
    async fn a_transaction_is_refused_when_two_servers_refuse_it() {
        let servers = start::<2>().await;
        let electrum = electrum(&servers);
        electrum.look().await;
        let not_sent = |reason, is_refused| {
            let reason = Error::new(reason);
            Err(NotSent { reason, is_refused })
        };
        let away = || Reply::Error(-32603, "my node is away");
        servers[0].on(SEND, away());
        servers[1].on(SEND, away());
        let nobody = not_sent("No chain server answers.", false);
        assert_eq!(electrum.broadcast("id", "00").await, nobody);
        servers[1].on(SEND, Reply::Error(1, "spent"));
        let one = not_sent("spent", false);
        assert_eq!(electrum.broadcast("id", "00").await, one);
        servers[0].on(SEND, Reply::Error(1, "gone"));
        let both = not_sent("gone", true);
        assert_eq!(electrum.broadcast("id", "00").await, both);
    }

    #[tokio::test]
    async fn a_transaction_that_nobody_answers_to_is_given_up_in_time() {
        let servers = start::<9>().await;
        let electrum = impatient(&servers);
        electrum.look().await;
        servers
            .iter()
            .for_each(|server| server.on(SEND, Reply::Silence));
        let started = Instant::now();
        assert!(give(&electrum).await.is_err());
        assert!(
            started.elapsed() < 4 * electrum.patience,
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn a_transaction_goes_first_to_those_who_answered_before() {
        let servers = start::<6>().await;
        let electrum = impatient(&servers);
        electrum.look().await;
        servers[..3]
            .iter()
            .for_each(|server| server.on(SEND, Reply::Silence));
        servers[3..]
            .iter()
            .for_each(|server| server.on(SEND, Reply::Result(json!("id"))));
        for _ in 0..2 {
            assert_eq!(give(&electrum).await, Ok(()));
        }
        assert_eq!(
            servers.each_ref().map(|s| s.asked(SEND)),
            [1, 1, 1, 2, 2, 2]
        );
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
        assert_eq!(give(&electrum).await, Ok(()));
        let behind = "No chain server that is up to date answers.";
        assert_eq!(ask(&electrum, "a").await, Err(Error::new(behind)));
        servers[3].is_away(true);
        assert!(give(&electrum).await.is_err());
        servers[3].is_away(false);
        *electrum.looked.lock().await = None;
        assert_eq!(give(&electrum).await, Ok(()));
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
