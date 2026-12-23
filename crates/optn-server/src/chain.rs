//! Reads and writes of the Bitcoin Cash chain, over the Electrum protocol
//! (Fulcrum servers).

use crate::http::tls_provider;
use optn_core::crypto::sha256;
use optn_core::funding::is_p2pkh;
use optn_core::offer::Coin;
use optn_core::tx::{parse_outpoint, TokenAmount, Transaction};
use optn_core::{bail, Error, Result};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use tokio_rustls::rustls::{self, pki_types::ServerName};
use tokio_rustls::TlsConnector;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Utxo {
    pub txid: String,
    pub vout: u32,
    pub satoshis: i64,
    /// 0 or below while in no block.
    pub height: i64,
    pub token: Option<TokenAmount>,
    pub has_nft: bool,
}

impl Utxo {
    pub fn outpoint(&self) -> String {
        format!("{}:{}", self.txid, self.vout)
    }

    /// Nothing on it but satoshis.
    pub fn is_plain(&self) -> bool {
        self.token.is_none() && !self.has_nft
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HistoryItem {
    #[serde(rename = "tx_hash")]
    pub txid: String,
    pub height: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tip {
    pub height: i64,
    /// Median time of the last 11 blocks: the clock transaction locktimes are compared with.
    pub median_time_past: i64,
}

pub enum Chain {
    Electrum(Electrum),
    #[cfg(test)]
    Fake(Arc<crate::testing::FakeChain>),
}

impl Chain {
    pub async fn utxos(&self, locking_bytecode: &[u8]) -> Result<Vec<Utxo>> {
        match self {
            Chain::Electrum(electrum) => electrum.utxos(locking_bytecode).await,
            #[cfg(test)]
            Chain::Fake(fake) => fake.utxos(locking_bytecode),
        }
    }

    /// Every transaction that pays or spends the script.
    pub async fn history(&self, locking_bytecode: &[u8]) -> Result<Vec<HistoryItem>> {
        match self {
            Chain::Electrum(electrum) => {
                electrum
                    .request(
                        "blockchain.scripthash.get_history",
                        json!([script_hash(locking_bytecode)]),
                    )
                    .await
            }
            #[cfg(test)]
            Chain::Fake(fake) => fake.history(locking_bytecode),
        }
    }

    pub async fn transaction(&self, txid: &str) -> Result<Transaction> {
        let transaction = match self {
            Chain::Electrum(electrum) => {
                let hex: String = electrum
                    .request("blockchain.transaction.get", json!([txid]))
                    .await?;
                Transaction::decode_hex(&hex)?
            }
            #[cfg(test)]
            Chain::Fake(fake) => fake.transaction(txid)?,
        };
        if transaction.txid() != txid {
            bail!("The chain server answered with another transaction than {txid}.");
        }
        Ok(transaction)
    }

    pub async fn tip(&self) -> Result<Tip> {
        match self {
            Chain::Electrum(electrum) => electrum.tip().await,
            #[cfg(test)]
            Chain::Fake(fake) => fake.tip(),
        }
    }

    /// Sends a transaction and returns its id. One that the network already has counts as sent.
    pub async fn broadcast(&self, transaction: &Transaction) -> Result<String> {
        let sent: Result<Value> = match self {
            Chain::Electrum(electrum) => {
                electrum
                    .request(
                        "blockchain.transaction.broadcast",
                        json!([transaction.encode_hex()]),
                    )
                    .await
            }
            #[cfg(test)]
            Chain::Fake(fake) => fake.broadcast(transaction).map(Value::from),
        };
        let txid = transaction.txid();
        if let Err(refused) = sent {
            // The answer may have got lost, or somebody sent the same transaction first.
            match self.transaction(&txid).await {
                Ok(known) if known == *transaction => {}
                _ => return Err(refused),
            }
        }
        Ok(txid)
    }

    /// Looks the coins up. Only unspent P2PKH coins without a token can pay for something here.
    pub async fn coins(&self, outpoints: &[String]) -> Result<Vec<Coin>> {
        let mut seen = HashSet::new();
        for outpoint in outpoints {
            let (_, vout) = parse_outpoint(outpoint)?;
            let (txid, _) = outpoint.split_once(':').expect("checked above");
            // One coin has one spelling, or it could be named twice.
            if *outpoint != format!("{}:{vout}", txid.to_lowercase()) {
                bail!("Funding outpoint \"{outpoint}\" must be lowercase \"txid:vout\".");
            }
            if !seen.insert(outpoint) {
                bail!("Duplicate funding outpoint {outpoint}.");
            }
        }
        let coins = all(outpoints.iter().map(|outpoint| self.coin(outpoint))).await;
        coins.into_iter().collect()
    }

    async fn coin(&self, outpoint: &str) -> Result<Coin> {
        let (_, vout) = parse_outpoint(outpoint)?;
        let (txid, _) = outpoint.split_once(':').expect("checked above");
        let transaction = self.transaction(txid).await?;
        let Some(output) = transaction.outputs.get(vout as usize) else {
            bail!("Transaction {txid} has no output {vout}.");
        };
        if output.has_token() {
            bail!("Outpoint {outpoint} carries a CashToken; only plain BCH coins can fund a contract.");
        }
        if !is_p2pkh(&output.locking_field) {
            bail!("Outpoint {outpoint} is not a P2PKH output.");
        }
        let unspent = self.utxos(&output.locking_field).await?;
        if !unspent.iter().any(|c| c.txid == txid && c.vout == vout) {
            bail!("Outpoint {outpoint} is already spent or unknown to the chain.");
        }
        Ok(Coin {
            txid: txid.to_string(),
            vout,
            satoshis: output.value as i64,
            locking_bytecode: output.locking_field.clone(),
        })
    }
}

/// Runs futures side by side and returns their results in order.
pub async fn all<F: std::future::Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut running: Vec<_> = futures.map(|future| (Box::pin(future), None)).collect();
    std::future::poll_fn(|context| {
        let mut waiting = false;
        for (future, result) in running.iter_mut().filter(|(_, result)| result.is_none()) {
            match future.as_mut().poll(context) {
                std::task::Poll::Ready(value) => *result = Some(value),
                std::task::Poll::Pending => waiting = true,
            }
        }
        if waiting {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    running
        .into_iter()
        .filter_map(|(_, result)| result)
        .collect()
}

// ---------------------------------------------------------------------------
// Electrum protocol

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

const PROTOCOL_VERSION: &str = "1.4.1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Longest answer read. The largest transaction is 1 MB, 2 MB in hex.
const MAX_ANSWER_BYTES: u64 = 16 * 1024 * 1024;

/// Keeps one connection and moves on to the next server when it fails.
pub struct Electrum {
    servers: Vec<ServerAddress>,
    /// Index of the server to connect to.
    current: AtomicUsize,
    connection: tokio::sync::Mutex<Option<Arc<Connection>>>,
    tls: TlsConnector,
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
        self.tasks.iter().for_each(|task| task.abort());
    }
}

#[derive(Deserialize)]
struct Answer {
    id: Option<u64>,
    #[serde(default)]
    result: Value,
    error: Option<Value>,
}

enum CallError {
    /// The server refused; asking again gives the same answer.
    Refused(Error),
    /// The connection is of no use any more.
    Lost(Error),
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
fn script_hash(locking_bytecode: &[u8]) -> String {
    let mut hash = sha256(locking_bytecode);
    hash.reverse();
    hex::encode(hash)
}

impl Electrum {
    pub fn new(servers: Vec<ServerAddress>) -> Electrum {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let config = rustls::ClientConfig::builder_with_provider(tls_provider())
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Electrum {
            servers,
            current: AtomicUsize::new(0),
            connection: tokio::sync::Mutex::new(None),
            tls: TlsConnector::from(Arc::new(config)),
        }
    }

    async fn connect(&self, server: &ServerAddress) -> Result<Arc<Connection>> {
        let failed =
            |error: String| Error::new(format!("{}:{}: {error}", server.host, server.port));
        let opening = async {
            let stream = TcpStream::connect((server.host.as_str(), server.port))
                .await
                .map_err(|error| failed(error.to_string()))?;
            stream.set_nodelay(true).ok();
            let connection = if server.tls {
                let name = ServerName::try_from(server.host.clone())
                    .map_err(|error| failed(error.to_string()))?;
                let stream = self.tls.connect(name, stream).await;
                let stream = stream.map_err(|error| failed(error.to_string()))?;
                Connection::over(tokio::io::split(stream))
            } else {
                Connection::over(stream.into_split())
            };
            let hello = json!(["OPTN Hedge", PROTOCOL_VERSION]);
            match connection.call("server.version", &hello).await {
                Ok(_) => Ok(Arc::new(connection)),
                Err(CallError::Refused(error) | CallError::Lost(error)) => {
                    Err(failed(error.to_string()))
                }
            }
        };
        timeout(CONNECT_TIMEOUT, opening)
            .await
            .unwrap_or_else(|_| Err(failed("no connection in time".into())))
    }

    /// The open connection, or a new one to the first server that answers.
    async fn connection(&self) -> Result<Arc<Connection>> {
        let mut open = self.connection.lock().await;
        if let Some(connection) = open.as_ref().filter(|connection| connection.is_open()) {
            return Ok(connection.clone());
        }
        let mut errors = Vec::new();
        for _ in &self.servers {
            let index = self.current.load(Ordering::Relaxed) % self.servers.len();
            match self.connect(&self.servers[index]).await {
                Ok(connection) => {
                    *open = Some(connection.clone());
                    return Ok(connection);
                }
                Err(error) => {
                    errors.push(error.to_string());
                    self.current.store(index + 1, Ordering::Relaxed);
                }
            }
        }
        bail!("No Electrum server answers: {}", errors.join("; "))
    }

    async fn request<T: DeserializeOwned>(&self, method: &str, parameters: Value) -> Result<T> {
        let mut attempts = 0;
        loop {
            let connection = self.connection().await?;
            match connection.call(method, &parameters).await {
                Ok(result) => {
                    return serde_json::from_value(result).map_err(|error| {
                        Error::new(format!("Unexpected answer to {method}: {error}"))
                    })
                }
                Err(CallError::Refused(error)) => return Err(error),
                Err(CallError::Lost(error)) => {
                    let mut open = self.connection.lock().await;
                    // Several requests can fail together; only the first one moves on.
                    if open.as_ref().is_some_and(|c| Arc::ptr_eq(c, &connection)) {
                        *open = None;
                        self.current.fetch_add(1, Ordering::Relaxed);
                    }
                    attempts += 1;
                    if attempts == 2 {
                        return Err(error);
                    }
                }
            }
        }
    }

    async fn utxos(&self, locking_bytecode: &[u8]) -> Result<Vec<Utxo>> {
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

    async fn tip(&self) -> Result<Tip> {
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

    async fn call(
        &self,
        method: &str,
        parameters: &Value,
    ) -> std::result::Result<Value, CallError> {
        let lost = |what: &str| CallError::Lost(Error::new(format!("Electrum {method}: {what}.")));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        match self.waiting.lock().unwrap().as_mut() {
            Some(waiting) => waiting.insert(id, sender),
            None => return Err(lost("the connection was closed")),
        };
        let mut request =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": parameters}).to_string();
        request.push('\n');
        if self.requests.send(request).is_err() {
            return Err(lost("the connection was closed"));
        }
        match timeout(REQUEST_TIMEOUT, receiver).await {
            Err(_) => Err(lost("no answer in time")),
            Ok(Err(_)) => Err(lost("the connection was closed")),
            Ok(Ok(answer)) => match answer.error.filter(|error| !error.is_null()) {
                None => Ok(answer.result),
                Some(error) => {
                    let message = error["message"].as_str().map(str::to_string);
                    let message = message.unwrap_or_else(|| error.to_string());
                    Err(CallError::Refused(Error::new(message)))
                }
            },
        }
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
    use crate::testing::{payment, spending, FakeChain, Trader, World};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn only_plain_unspent_coins_can_pay() {
        let fake = Arc::new(FakeChain::default());
        let script = Trader::new(11).script();
        let token = [&[0xef], &[1; 32][..], &[0x10, 1], &script].concat();
        let outputs = [script.clone(), token, vec![0x51], script.clone()];
        let txid = fake.add(payment(&outputs.map(|script| (script, 1_000))));
        fake.add(spending(&txid, 3));
        let chain = Chain::Fake(fake);

        let coin = |vout: &str| format!("{txid}:{vout}");
        let coins = chain.coins(&[coin("0")]).await.unwrap();
        assert_eq!((coins.len(), coins[0].satoshis), (1, 1_000));
        assert_eq!(
            (coins[0].outpoint(), &coins[0].locking_bytecode),
            (coin("0"), &script)
        );
        for (outpoints, expected) in [
            (vec![coin("1")], "carries a CashToken"),
            (vec![coin("2")], "not a P2PKH output"),
            (vec![coin("3")], "already spent"),
            (vec![coin("4")], "has no output 4"),
            (vec![coin("0"), coin("0")], "Duplicate"),
            (vec![coin("0").to_uppercase()], "must be lowercase"),
            (vec![coin("00")], "must be lowercase"),
            (vec!["zz:0".into()], "outpoint"),
            (vec![format!("{}:0", "ab".repeat(32))], "No such"),
        ] {
            let refused = chain.coins(&outpoints).await.unwrap_err().to_string();
            assert!(refused.contains(expected), "{expected}: {refused}");
        }
    }

    #[tokio::test]
    async fn a_transaction_that_arrived_counts_as_sent() {
        let world = World::new(&[]);
        let chain = world.app.chain().unwrap();
        let spend = |outpoint: String, satoshis: i64| {
            let (txid, _) = outpoint.split_once(':').unwrap();
            let mut transaction = spending(txid, 0);
            transaction.outputs = payment(&[(world.long.script(), satoshis.into())]).outputs;
            let sources = world.chain.transaction(txid).unwrap().outputs;
            let signed = transaction.sign_p2pkh_input(0, &world.short.key, &sources);
            signed.unwrap();
            transaction
        };
        let coin = world.fund(&world.short, 10_000);
        let transaction = spend(coin.clone(), 9_000);
        world.chain.ledger().loses_answers = true;
        assert_eq!(chain.broadcast(&transaction).await, Ok(transaction.txid()));
        world.chain.ledger().loses_answers = false;
        assert_eq!(chain.broadcast(&transaction).await, Ok(transaction.txid()));
        let conflict = chain.broadcast(&spend(coin, 8_000)).await.unwrap_err();
        assert!(conflict.to_string().contains("conflict"), "{conflict}");
        let cheap = spend(world.fund(&world.short, 10_000), 9_999);
        assert!(chain.broadcast(&cheap).await.is_err());
        assert_eq!(world.chain.ledger().sent, [transaction]);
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

    /// Answers every request with its method, except that `closing` ends the connection.
    async fn server(closing: &'static str) -> ServerAddress {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (reader, mut writer) = stream.into_split();
                    let mut lines = BufReader::new(reader).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let request: Value = serde_json::from_str(&line).unwrap();
                        let method = request["method"].as_str().unwrap();
                        if method == closing {
                            return;
                        }
                        let answer = match method {
                            "refuse" => {
                                json!({"id": request["id"], "error": {"code": 1, "message": "no"}})
                            }
                            _ => json!({"id": request["id"], "result": [port, method]}),
                        };
                        let answer = format!("{answer}\n");
                        writer.write_all(answer.as_bytes()).await.unwrap();
                    }
                });
            }
        });
        ServerAddress::parse(&format!("127.0.0.1:{port}:tcp")).unwrap()
    }

    #[tokio::test]
    async fn requests_share_a_connection_and_move_to_the_next_server_when_it_is_lost() {
        let (first, second) = (server("hang up").await, server("").await);
        let electrum = Electrum::new(vec![first.clone(), second.clone()]);
        type Reply = (u16, String);
        let ask = |method: &'static str| electrum.request::<Reply>(method, json!([]));
        let answers = all(["a", "b", "c"].into_iter().map(ask)).await;
        let expected = ["a", "b", "c"].map(|method| Ok((first.port, method.to_string())));
        assert_eq!(answers, expected);
        assert_eq!(ask("refuse").await.unwrap_err().to_string(), "no");
        assert_eq!(ask("a").await.unwrap().0, first.port);
        assert_eq!(ask("hang up").await.unwrap().0, second.port);
        assert_eq!(ask("a").await.unwrap().0, second.port);
    }

    #[tokio::test]
    async fn a_request_that_is_given_up_leaves_no_half_line_behind() {
        let electrum = Electrum::new(vec![server("").await]);
        let ask = |method: &'static str, parameters| {
            electrum.request::<(u16, String)>(method, parameters)
        };
        ask("a", json!([])).await.unwrap();
        // More than fits into the buffers of the connection.
        let mut long = Box::pin(ask("b", json!(["x".repeat(32 << 20)])));
        std::future::poll_fn(|context| {
            assert!(std::future::Future::poll(long.as_mut(), context).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        drop(long);
        let connection = electrum.connection.lock().await.clone().unwrap();
        assert_eq!(ask("c", json!([])).await.unwrap().1, "c");
        let same = electrum.connection.lock().await.clone().unwrap();
        assert!(Arc::ptr_eq(&connection, &same));
    }

    #[tokio::test]
    async fn no_server_is_an_error_that_names_them() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let address = ServerAddress::parse(&format!("127.0.0.1:{port}:tcp")).unwrap();
        let electrum = Electrum::new(vec![address]);
        let error = electrum.request::<Value>("a", json!([])).await.unwrap_err();
        assert!(error.to_string().contains(&port.to_string()), "{error}");
    }
}
