//! Nodes of the network, reached over its own protocol. A payout goes out through them while no
//! chain server takes it: three nodes get it, our own before others, and it is out when one of our
//! own shows it afterwards, or one that did not get it from here. Nothing else is asked of them.
//! What a node says can be a lie, can be endless, and can stop in the middle.

use crate::chain::all;
use crate::electrum::checkpoint;
use optn_core::address::Network;
use optn_core::crypto::hash256;
use optn_core::tx::{parse_txid, Transaction};
use optn_core::{bail, Error, Result};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{lookup_host, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

/// A host and its port. The name of a public one can lead to many nodes.
pub type NodeAddress = (String, u16);

/// So many public nodes are met in one look.
const LOOK_AT: usize = 3;
/// Which of the nodes get a payout. The other one only watches. It is chosen second, because there
/// can be fewer than four.
const GETS_IT: [bool; 4] = [true, false, true, true];
/// Longest message read, as in the protocol.
const MAX_MESSAGE_BYTES: usize = 2 * 1024 * 1024;
const PROTOCOL_VERSION: i32 = 70_015;
/// It says what is done here, and not by whom.
const USER_AGENT: &[u8] = b"/tx-relay:1.0/";
/// So many characters of why a node refuses something go to the log.
const MAX_REASON: usize = 111;

#[derive(Debug, Clone, Copy)]
struct Times {
    /// For a connection, the greeting, and the proof that it is a node of this chain.
    meet: Duration,
    /// For everything around one payout.
    give: Duration,
    /// Between two questions whether a node has it by now. A node waits two seconds before it asks
    /// a stranger for what was offered.
    ask: Duration,
    /// Until the same payout is given again, to other nodes.
    again: Duration,
    /// The same for one that is out.
    again_when_out: Duration,
    /// Between two looks at nodes that nobody needs.
    look: Duration,
    /// Until the next look after one that found a fault, and twice as long after each further one.
    look_again: Duration,
}

const TIMES: Times = Times {
    meet: Duration::from_secs(5),
    give: Duration::from_secs(30),
    ask: Duration::from_secs(3),
    again: Duration::from_secs(300),
    again_when_out: Duration::from_secs(3_600),
    look: Duration::from_secs(1_800),
    look_again: Duration::from_secs(60),
};

pub struct Nodes {
    network: Network,
    own: Vec<NodeAddress>,
    public: Vec<NodeAddress>,
    times: Times,
    /// What became of the payouts, by their ids. Held while one is given, so it is one at a time.
    given: tokio::sync::Mutex<HashMap<String, Given>>,
    seen: Mutex<NodesSeen>,
}

struct Given {
    at: Instant,
    outcome: Outcome,
}

/// What became of a payout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Out,
    Refused,
    /// Nodes were offered it, but none that counts shows it.
    NotShown,
    /// No node answers.
    Nobody,
}

/// What `/health` tells about the last look. It names no node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodesSeen {
    pub own_listed: usize,
    pub own_answering: usize,
    /// A few of the many.
    pub public_asked: usize,
    pub public_answering: usize,
    /// The one in the middle of those they gave.
    pub height: Option<i64>,
}

/// The nodes to try for one payout.
struct Queue {
    own: Mutex<VecDeque<SocketAddr>>,
    public: Mutex<VecDeque<SocketAddr>>,
    /// Whether one that is to get the payout answered.
    was_offered: AtomicBool,
}

/// A transaction in the words of the protocol.
struct Parcel {
    /// Its kind and its id.
    entry: [u8; 36],
    bytes: Vec<u8>,
}

/// A node that has shown a block which only this chain has.
#[derive(Debug)]
struct Peer {
    network: Network,
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    height: i64,
}

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    /// The whole transaction.
    Shown,
    Refused,
}

impl NodesSeen {
    /// Whether a payout can go out through them. One of our own does that alone, but then none of
    /// them may be away.
    pub fn is_well(&self) -> bool {
        self.own_answering == self.own_listed && (self.own_listed > 0 || self.public_answering > 1)
    }
}

impl Outcome {
    fn into_result(self) -> Result<()> {
        Err(Error::new(match self {
            Outcome::Out => return Ok(()),
            Outcome::Refused => "Nodes refuse the payout.",
            Outcome::NotShown => "Nodes were given the payout, but no other one shows it yet.",
            Outcome::Nobody => "No node answers.",
        }))
    }
}

impl Nodes {
    /// `None` when no node is listed.
    pub fn new(own: Vec<NodeAddress>, public: Vec<NodeAddress>, network: Network) -> Option<Nodes> {
        let is_listed = !own.is_empty() || !public.is_empty();
        is_listed.then(|| Nodes {
            network,
            own,
            public,
            times: TIMES,
            given: tokio::sync::Mutex::default(),
            seen: Mutex::default(),
        })
    }

    /// What the last look found.
    pub fn seen(&self) -> NodesSeen {
        *self.seen.lock().unwrap()
    }

    /// Looks at them again and again, so that a fault shows before they are needed.
    pub async fn keep_looking(&self) {
        let mut wait = self.times.look_again;
        loop {
            self.look().await;
            if self.seen().is_well() {
                wait = self.times.look_again;
                sleep(self.times.look).await;
            } else {
                sleep(wait).await;
                wait = self.times.look.min(2 * wait);
            }
        }
    }

    /// Meets our own nodes and a few public ones.
    pub async fn look(&self) {
        let height_at = async |address: SocketAddr| {
            let peer = self.meet(address, false).await.ok()?;
            Some(peer.height)
        };
        let height_of = async |name: &NodeAddress| {
            let addresses = self.find(std::slice::from_ref(name)).await;
            height_at(*addresses.front()?).await
        };
        let own = all(self.own.iter().map(height_of)).await;
        let public = self.find(&self.public).await.into_iter().take(LOOK_AT);
        let public = all(public.map(height_at)).await;
        let mut heights: Vec<i64> = own.iter().chain(&public).flatten().copied().collect();
        heights.sort_unstable();
        *self.seen.lock().unwrap() = NodesSeen {
            own_listed: own.len(),
            own_answering: own.iter().flatten().count(),
            public_asked: public.len(),
            public_answering: public.iter().flatten().count(),
            height: heights.get(heights.len() / 2).copied(),
        };
    }

    /// Gives a payout to nodes and returns when it is out. The same one is given again only after a
    /// while, however often somebody asks. One that was out before stays so unless they refuse it.
    pub async fn give(&self, payout: &Transaction, was_out: bool) -> Result<()> {
        let mut given = self.given.lock().await;
        let txid = payout.txid();
        if let Some(Given { at, outcome }) = given.get(&txid) {
            let wait = match outcome {
                Outcome::Out => self.times.again_when_out,
                _ => self.times.again,
            };
            if at.elapsed() < wait {
                return outcome.into_result();
            }
        }
        let outcome = match self.hand_out(payout).await {
            // Nodes say nothing about a transaction that they have had for a while.
            Outcome::NotShown | Outcome::Nobody if was_out => Outcome::Out,
            outcome => outcome,
        };
        match outcome.into_result() {
            Ok(()) => println!("Payout {txid} is out through nodes of the network."),
            Err(error) => eprintln!("Payout {txid}: {error}"),
        }
        if outcome != Outcome::Nobody {
            let at = Instant::now();
            given.retain(|_, given| given.at.elapsed() < 2 * self.times.again_when_out);
            given.insert(txid, Given { at, outcome });
        }
        outcome.into_result()
    }

    async fn hand_out(&self, payout: &Transaction) -> Outcome {
        let parcel = Arc::new(Parcel::of(payout));
        let (own, mut public) = tokio::join!(self.find(&self.own), self.find(&self.public));
        if self.public.is_empty() {
            // Some show a transaction to everybody but the one who brought it, so the witness asks
            // our own then.
            public.clone_from(&own);
        }
        let queue = Arc::new(Queue {
            own: Mutex::new(own),
            public: Mutex::new(public),
            was_offered: AtomicBool::new(false),
        });
        let mut talks = JoinSet::new();
        for gets_it in GETS_IT {
            let (parcel, queue) = (parcel.clone(), queue.clone());
            let first = queue.next(gets_it);
            let (network, times) = (self.network, self.times);
            talks.spawn(async move {
                let talk = queue.talk_with_one(first, &parcel, gets_it, network, times);
                (gets_it, timeout(times.give, talk).await.ok().flatten())
            });
        }
        let mut still_offering = GETS_IT.iter().filter(|gets_it| **gets_it).count();
        let (mut has_it, mut is_refused) = (false, false);
        while let Some(talk) = talks.join_next().await {
            let (gets_it, heard) = talk.expect("talking to a node does not panic");
            match heard {
                Some((Heard::Shown, is_own)) if is_own || !gets_it => {
                    // The others go on by themselves.
                    talks.detach_all();
                    return Outcome::Out;
                }
                Some((Heard::Shown, _)) => has_it = true,
                Some((Heard::Refused, _)) => is_refused = true,
                None => {}
            }
            still_offering -= usize::from(gets_it);
            // Then nobody is left who could pass it on.
            if still_offering == 0 && !has_it {
                break;
            }
        }
        match queue.was_offered.load(Ordering::Relaxed) {
            true if is_refused && !has_it => Outcome::Refused,
            true => Outcome::NotShown,
            false => Outcome::Nobody,
        }
    }

    async fn meet(&self, address: SocketAddr, wants_news: bool) -> Result<Peer> {
        meet(address, self.network, wants_news, self.times.meet).await
    }

    /// What these names lead to: one address of each name in turn, in no particular order. Nobody is
    /// in it twice, or a node could be the witness of what it was given itself.
    async fn find(&self, names: &[NodeAddress]) -> VecDeque<SocketAddr> {
        let look_up = async |(host, port): &NodeAddress| {
            let found = timeout(self.times.meet, lookup_host((host.as_str(), *port))).await;
            let mut found: Vec<_> = found.into_iter().flatten().flatten().collect();
            shuffle(&mut found);
            found
        };
        let mut lists = all(names.iter().map(look_up)).await;
        shuffle(&mut lists);
        let longest = lists.iter().map(Vec::len).max().unwrap_or_default();
        let turn = |turn: usize| lists.iter().filter_map(move |list| list.get(turn).copied());
        let mut known = HashSet::new();
        let addresses = (0..longest).flat_map(turn);
        addresses.filter(|address| known.insert(*address)).collect()
    }
}

impl Queue {
    /// The next node to try, and whether it is our own.
    fn next(&self, gets_it: bool) -> Option<(SocketAddr, bool)> {
        let mut own = self.own.lock().unwrap();
        if let Some(address) = gets_it.then(|| own.pop_front()).flatten() {
            return Some((address, true));
        }
        let address = self.public.lock().unwrap().pop_front()?;
        Some((address, false))
    }

    /// Goes from node to node until one shows the payout or refuses it, and says whether that one
    /// is our own.
    async fn talk_with_one(
        &self,
        first: Option<(SocketAddr, bool)>,
        parcel: &Parcel,
        gets_it: bool,
        network: Network,
        times: Times,
    ) -> Option<(Heard, bool)> {
        let mut next = first;
        while let Some((address, is_own)) = next {
            if let Ok(peer) = meet(address, network, !gets_it, times.meet).await {
                self.was_offered.fetch_or(gets_it, Ordering::Relaxed);
                if let Ok(heard) = peer.talk(parcel, gets_it, times.ask).await {
                    return Some((heard, is_own));
                }
            }
            next = self.next(gets_it);
        }
        None
    }
}

impl Parcel {
    fn of(transaction: &Transaction) -> Parcel {
        let bytes = transaction.encode();
        let mut entry = [0; 36];
        entry[0] = 1;
        entry[4..].copy_from_slice(&hash256(&bytes));
        Parcel { entry, bytes }
    }

    fn id(&self) -> &[u8] {
        &self.entry[4..]
    }

    /// A list with nothing else on it.
    fn list(&self) -> Vec<u8> {
        [&[1], &self.entry[..]].concat()
    }

    /// Whether a list has it. How long the list says it is does not matter.
    fn is_on(&self, list: &[u8]) -> bool {
        list.rchunks_exact(36).any(|entry| entry == self.entry)
    }
}

impl Peer {
    /// Offers the payout to a node that is to get it. Ends when the node shows it or refuses it.
    async fn talk(self, parcel: &Parcel, gets_it: bool, ask_every: Duration) -> Result<Heard> {
        let network = self.network;
        let mut reader = self.reader;
        let writer = tokio::sync::Mutex::new(self.writer);
        let tell = async |name: &str, payload: &[u8]| {
            let mut writer = writer.lock().await;
            write_message(&mut *writer, network, name, payload).await
        };
        let listening = async {
            if gets_it {
                tell("inv", &parcel.list()).await?;
            }
            loop {
                let (name, said) = read_message(&mut reader, network).await?;
                match name.as_str() {
                    "getdata" if gets_it && parcel.is_on(&said) => {
                        tell("tx", &parcel.bytes).await?;
                    }
                    // An id is easy to repeat. Whoever has the transaction can show it.
                    "inv" if parcel.is_on(&said) => tell("getdata", &parcel.list()).await?,
                    "tx" if said == parcel.bytes => return Ok(Heard::Shown),
                    "reject" if gets_it && said.ends_with(parcel.id()) => {
                        eprintln!("A node refuses a payout: {}", reason_in(&said));
                        return Ok(Heard::Refused);
                    }
                    _ => {}
                }
            }
        };
        let asking = async {
            loop {
                sleep(ask_every).await;
                if let Err(error) = tell("getdata", &parcel.list()).await {
                    return error;
                }
            }
        };
        tokio::select! {
            heard = listening => heard,
            error = asking => Err(error),
        }
    }
}

/// Connects to a node, greets it, and has it show the block that only this chain has.
async fn meet(
    address: SocketAddr,
    network: Network,
    wants_news: bool,
    patience: Duration,
) -> Result<Peer> {
    let (_, checkpoint) = checkpoint(network);
    let mut checkpoint = parse_txid(checkpoint)?;
    checkpoint.reverse();
    let meeting = async {
        let stream = TcpStream::connect(address).await.map_err(failed)?;
        stream.set_nodelay(true).ok();
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        write_message(&mut writer, network, "version", &greeting(wants_news)).await?;
        let mut height = None;
        loop {
            let (name, said) = read_message(&mut reader, network).await?;
            match name.as_str() {
                "version" => {
                    height = height_in(&said);
                    write_message(&mut writer, network, "verack", &[]).await?;
                }
                "verack" => {
                    let question = question_for(&checkpoint);
                    write_message(&mut writer, network, "getheaders", &question).await?;
                }
                "headers" => {
                    let header = said.get(1..81).unwrap_or_default();
                    let Some(height) = height.filter(|_| hash256(header) == checkpoint) else {
                        bail!("no node of {}", network.as_str());
                    };
                    return Ok(Peer {
                        network,
                        reader,
                        writer,
                        height,
                    });
                }
                _ => {}
            }
        }
    };
    let met = timeout(patience, meeting).await;
    met.unwrap_or_else(|_| bail!("not in time"))
}

fn shuffle<T>(items: &mut [T]) {
    items.sort_by_cached_key(|_| getrandom::u64().expect("the system has randomness"));
}

fn failed(error: std::io::Error) -> Error {
    Error::new(error.to_string())
}

/// The first bytes of every message.
fn magic(network: Network) -> [u8; 4] {
    match network {
        Network::Mainnet => [0xe3, 0xe1, 0xf3, 0xe8],
        Network::Chipnet => [0xe2, 0xb7, 0xda, 0xaf],
    }
}

async fn write_message(
    writer: &mut (impl AsyncWrite + Unpin),
    network: Network,
    name: &str,
    payload: &[u8],
) -> Result<()> {
    let mut message = magic(network).to_vec();
    message.extend_from_slice(name.as_bytes());
    message.resize(16, 0);
    message.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    message.extend_from_slice(&hash256(payload)[..4]);
    message.extend_from_slice(payload);
    writer.write_all(&message).await.map_err(failed)
}

/// The name of the next message, and what it says.
async fn read_message(
    reader: &mut (impl AsyncRead + Unpin),
    network: Network,
) -> Result<(String, Vec<u8>)> {
    let mut head = [0; 24];
    reader.read_exact(&mut head).await.map_err(failed)?;
    if head[..4] != magic(network) {
        bail!("no node of {}", network.as_str());
    }
    let length = u32::from_le_bytes(head[16..20].try_into().unwrap()) as usize;
    if length > MAX_MESSAGE_BYTES {
        bail!("a message of {length} bytes");
    }
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload).await.map_err(failed)?;
    if head[20..] != hash256(&payload)[..4] {
        bail!("a damaged message");
    }
    let name = String::from_utf8_lossy(&head[4..16]);
    Ok((name.trim_end_matches('\0').to_string(), payload))
}

/// What a connection begins with. It gives away neither an address nor a height.
fn greeting(wants_news: bool) -> Vec<u8> {
    let mut random = [0; 8];
    getrandom::fill(&mut random).expect("the system has randomness");
    let now = crate::app::now_ms() / 1_000;
    let mut greeting = PROTOCOL_VERSION.to_le_bytes().to_vec();
    greeting.extend([0; 8]); // no services
    greeting.extend(now.to_le_bytes());
    greeting.extend([0; 26 + 26]); // the addresses of both
    greeting.extend(random);
    greeting.push(USER_AGENT.len() as u8);
    greeting.extend(USER_AGENT);
    greeting.extend([0; 4]); // the height
    greeting.push(wants_news.into());
    greeting
}

/// The height in the greeting of a node, which stands behind a name of any length.
fn height_in(greeting: &[u8]) -> Option<i64> {
    let height = 81 + usize::from(*greeting.get(80)?);
    let height = greeting.get(height..height + 4)?;
    Some(i32::from_le_bytes(height.try_into().ok()?).into())
}

/// Asks for the header of one block.
fn question_for(block: &[u8; 32]) -> Vec<u8> {
    [&PROTOCOL_VERSION.to_le_bytes()[..], &[0], block].concat()
}

/// Why a node refuses a transaction, in its own words.
fn reason_in(reject: &[u8]) -> String {
    // Before them the kind of the message, a code and their length, and behind them the id.
    let words = reject.get(5..reject.len() - 32).unwrap_or_default();
    let words = String::from_utf8_lossy(words);
    let words = words.chars().filter(|character| !character.is_control());
    words.take(MAX_REASON).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::electrum::tests::CHECKPOINT;
    use crate::testing::{FakeChain, World};
    use tokio::net::TcpListener;
    use tokio::sync::{broadcast, mpsc};

    const QUICK: Times = Times {
        meet: Duration::from_secs(1),
        give: Duration::from_secs(20),
        ask: Duration::from_millis(20),
        look_again: Duration::from_millis(20),
        ..TIMES
    };
    /// The header of mainnet's block 932,228.
    const MAINNET_CHECKPOINT: &str = "00a0583200de454a7c795411316c0fbe112e5eb3758fe9ecfa0c63000000000000000000523c0162d5e86d42f22940e3656db72e3d7fe4d71cabd091577af746bbceeafe2fd65869421d0118e84d59dd";

    pub fn quick(nodes: Nodes) -> Nodes {
        Nodes {
            times: QUICK,
            ..nodes
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum Manners {
        Honest,
        /// Honest, but it follows a chain with 20,000 more blocks.
        Ahead,
        /// Never says anything.
        Silent,
        /// Is something else altogether.
        Stranger,
        /// Shows a block of another chain.
        OtherChain,
        /// Announces a message of four gigabytes.
        Endless,
        /// Talks all the time, but never to the point.
        Chatty,
        /// Hangs up as soon as it is to do something.
        HangsUp,
        /// Takes a transaction and shows it, but tells nobody else.
        Swallows,
        /// Repeats every id, and has something else to show for it.
        Echoes,
        /// Shows a transaction only to those it told about it, as Knuth does. That is never the one
        /// who brought it.
        Discreet,
    }
    use Manners::*;

    /// Nodes that tell each other at once what they get.
    pub struct Net {
        chain: Arc<FakeChain>,
        network: Network,
        /// The transactions they have, by the entries that name them.
        pool: Mutex<HashMap<Vec<u8>, Vec<u8>>>,
        news: broadcast::Sender<Vec<u8>>,
        /// What each of them was told: the names of the messages.
        heard: Mutex<Vec<(usize, String)>>,
    }

    /// A world whose server knows public nodes with these manners.
    pub async fn world_with(manners: &[Manners], settings: &[(&str, &str)]) -> (World, Arc<Net>) {
        let mut doors = Vec::new();
        for _ in manners {
            doors.push(TcpListener::bind("127.0.0.1:0").await.unwrap());
        }
        let names = doors.iter().map(|door| door.local_addr().unwrap());
        let names: Vec<_> = names.map(|address| address.to_string()).collect();
        let names = names.join(",");
        let world = World::new(&[settings, &[("PUBLIC_NODES", &names)]].concat());
        world.chain.ledger().tip.height = 900_000;
        let net = Net::start(doors, manners, &world);
        (world, net)
    }

    impl Net {
        fn start(doors: Vec<TcpListener>, manners: &[Manners], world: &World) -> Arc<Net> {
            let net = Arc::new(Net {
                chain: world.chain.clone(),
                network: world.app.config.network,
                pool: Mutex::default(),
                news: broadcast::channel(100).0,
                heard: Mutex::default(),
            });
            for (node, (door, manners)) in doors.into_iter().zip(manners).enumerate() {
                let (net, manners) = (net.clone(), *manners);
                tokio::spawn(async move {
                    while let Ok((visitor, _)) = door.accept().await {
                        let net = net.clone();
                        tokio::spawn(async move { net.serve(node, manners, visitor).await });
                    }
                });
            }
            net
        }

        /// How often one of the nodes was told this.
        fn count(&self, node: usize, message: &str) -> usize {
            let heard = self.heard.lock().unwrap();
            let told = heard
                .iter()
                .filter(|(to, name)| *to == node && name == message);
            told.count()
        }

        /// How often a node was greeted.
        pub fn visits(&self) -> usize {
            let heard = self.heard.lock().unwrap();
            heard.iter().filter(|(_, name)| name == "version").count()
        }

        /// They lose what they have.
        pub fn forget(&self) {
            self.pool.lock().unwrap().clear();
        }

        /// They have had the transaction for a while.
        fn has(&self, transaction: &Transaction) {
            let Parcel { entry, bytes } = Parcel::of(transaction);
            self.pool.lock().unwrap().insert(entry.to_vec(), bytes);
        }

        /// What a node says in return for a transaction, if it says something.
        fn take(&self, bytes: &[u8]) -> Option<Vec<u8>> {
            let transaction = Transaction::decode(bytes).unwrap();
            let taken = self.chain.ledger().take(&transaction);
            match taken.map_err(|reason| reason.to_string()) {
                Ok(()) => {
                    self.has(&transaction);
                    let _ = self.news.send(Parcel::of(&transaction).entry.to_vec());
                    None
                }
                // It could still learn of the missing coin.
                Err(reason) if reason.contains("missing") => None,
                Err(reason) => {
                    let words = [&[2], &b"tx"[..], &[0x10, reason.len() as u8]].concat();
                    Some([&words, reason.as_bytes(), Parcel::of(&transaction).id()].concat())
                }
            }
        }

        async fn serve(&self, node: usize, manners: Manners, visitor: TcpStream) -> Result<()> {
            let network = self.network;
            let (reader, mut writer) = visitor.into_split();
            let greets_with = match manners {
                Stranger => b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec(),
                Endless => [&magic(network), &b"version\0\0\0\0\0"[..], &[0xff; 8]].concat(),
                _ => Vec::new(),
            };
            writer.write_all(&greets_with).await.map_err(failed)?;
            let mut say = async |name: &str, payload: &[u8]| {
                write_message(&mut writer, network, name, payload).await
            };
            let mut news = self.news.subscribe();
            let (sender, mut messages) = mpsc::channel(10);
            tokio::spawn(async move {
                let mut reader = BufReader::new(reader);
                while let Ok(message) = read_message(&mut reader, network).await {
                    let _ = sender.send(message).await;
                }
            });
            let (mut wants_news, mut has_it, mut was_told) = (false, false, false);
            loop {
                let (name, said) = tokio::select! {
                    message = messages.recv() => match message {
                        Some(message) => message,
                        None => return Ok(()),
                    },
                    entry = news.recv() => {
                        // Nobody is told what they said themselves.
                        if wants_news && !has_it {
                            say("inv", &[&[1], &entry.unwrap()[..]].concat()).await?;
                            was_told = true;
                        }
                        continue;
                    }
                };
                self.heard.lock().unwrap().push((node, name.clone()));
                let known = said.get(1..).and_then(|entry| {
                    let pool = self.pool.lock().unwrap();
                    pool.get(entry).cloned()
                });
                match (name.as_str(), manners) {
                    (_, Silent | Stranger | Endless) => {}
                    (_, Chatty) => loop {
                        say("ping", &[7; 8]).await?;
                        sleep(Duration::from_millis(1)).await;
                    },
                    ("version", _) => {
                        wants_news = said.last() == Some(&1);
                        let height = self.chain.ledger().tip.height as i32;
                        let height = height + if manners == Ahead { 20_000 } else { 0 };
                        let mut own = greeting(true);
                        let place = own.len() - 5;
                        own[place..place + 4].copy_from_slice(&height.to_le_bytes());
                        say("version", &own).await?;
                        say("verack", &[]).await?;
                    }
                    ("getheaders", _) => {
                        let is_mainnet = (network == Network::Mainnet) != (manners == OtherChain);
                        let header = if is_mainnet {
                            MAINNET_CHECKPOINT
                        } else {
                            CHECKPOINT
                        };
                        let mut id: [u8; 32] = parse_txid(checkpoint(network).1).unwrap();
                        id.reverse();
                        assert_eq!(said, question_for(&id));
                        say(
                            "headers",
                            &[&[1], &hex::decode(header).unwrap()[..], &[0]].concat(),
                        )
                        .await?;
                    }
                    ("inv" | "getdata", HangsUp) => return Ok(()),
                    ("getdata", Echoes) => {
                        say("inv", &said).await?;
                        say("tx", &[1; 60]).await?;
                    }
                    ("inv", _) => {
                        has_it = true;
                        if known.is_none() {
                            say("getdata", &said).await?;
                        }
                    }
                    ("tx", Swallows | Echoes) => {
                        // It shows it to whoever it got it from.
                        while let Some((name, _)) = messages.recv().await {
                            if name == "getdata" && manners == Swallows {
                                say("tx", &said).await?;
                            }
                        }
                    }
                    ("tx", _) => {
                        if let Some(refusal) = self.take(&said) {
                            say("reject", &refusal).await?;
                        }
                    }
                    ("getdata", Discreet) if !was_told => say("notfound", &said).await?,
                    ("getdata", _) => match known {
                        Some(bytes) => say("tx", &bytes).await?,
                        None => say("notfound", &said).await?,
                    },
                    _ => {}
                }
            }
        }
    }

    /// A payment that the network has not seen, nodes with these manners, and their addresses.
    async fn start(manners: &[Manners]) -> (World, Transaction, Arc<Net>, Vec<NodeAddress>) {
        let (world, net) = world_with(manners, &[]).await;
        let payment = world.spend(&world.fund(&world.short, 10_000), 9_000);
        let addresses = world.app.config.public_nodes.clone();
        (world, payment, net, addresses)
    }

    fn nodes(own: &[NodeAddress], public: &[NodeAddress]) -> Nodes {
        quick(Nodes::new(own.to_vec(), public.to_vec(), Network::Chipnet).unwrap())
    }

    /// Lets the time of a payout pass.
    async fn forget_when(nodes: &Nodes, wait: Duration) {
        let mut given = nodes.given.lock().await;
        for given in given.values_mut() {
            given.at = given.at.checked_sub(wait).unwrap();
        }
    }

    pub async fn until(is_so: impl Fn() -> bool) {
        let is_so = async {
            while !is_so() {
                sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(Duration::from_secs(20), is_so)
            .await
            .expect("in time");
    }

    #[tokio::test]
    async fn three_nodes_get_a_payout_and_a_fourth_one_shows_it() {
        let (world, payout, net, public) = start(&[Honest; 6]).await;
        assert_eq!(nodes(&[], &public).give(&payout, false).await, Ok(()));
        assert_eq!(world.chain.ledger().sent, [payout]);
        let offered = || (0..6).filter(|node| net.count(*node, "inv") > 0).count();
        until(|| offered() == 3).await;
        assert_eq!(net.visits(), 4);
        // The fourth one was only asked.
        let witness = |node: &usize| net.count(*node, "version") > net.count(*node, "inv");
        let witness: Vec<_> = (0..6).filter(witness).collect();
        assert_eq!(witness.len(), 1);
        assert_eq!(net.count(witness[0], "tx"), 0);
        assert!(net.count(witness[0], "getdata") > 0);
    }

    #[tokio::test]
    async fn an_own_node_comes_first_and_needs_no_witness() {
        let (_world, payout, net, all) = start(&[Honest, Silent, Silent, Silent, Silent]).await;
        assert_eq!(
            nodes(&all[..1], &all[1..]).give(&payout, false).await,
            Ok(())
        );
        assert_eq!(net.count(0, "tx"), 1);
        // The others are still offered it, and one that says nothing is still replaced.
        until(|| net.visits() == 5).await;
        // Also when it is the only one, not the first one of our own, or shows nothing to the one who
        // brought it.
        for own in [&[Honest][..], &[Silent, Honest], &[Discreet]] {
            let (_world, payout, _, own) = start(own).await;
            assert_eq!(nodes(&own, &[]).give(&payout, false).await, Ok(()));
        }
        // While it is away, the public ones do.
        let (_world, payout, _, all) = start(&[Silent, Honest, Honest]).await;
        assert_eq!(
            nodes(&all[..1], &all[1..]).give(&payout, false).await,
            Ok(())
        );
    }

    fn not_shown() -> Result<()> {
        Outcome::NotShown.into_result()
    }

    #[tokio::test]
    async fn a_public_node_cannot_vouch_for_itself() {
        let (_world, payout, net, public) = start(&[Honest]).await;
        // It is in the list twice.
        let twice = [&public[..], &public].concat();
        let mut nodes = nodes(&[], &twice);
        nodes.times.give = Duration::from_millis(500);
        assert_eq!(nodes.give(&payout, false).await, not_shown());
        assert_eq!(net.visits(), 1);
        for manners in [Swallows, Echoes] {
            let (world, payout, _, public) = start(&[manners; 4]).await;
            nodes.public = public;
            assert_eq!(nodes.give(&payout, false).await, not_shown(), "{manners:?}");
            assert_eq!(world.chain.ledger().sent, []);
        }
    }

    /// Each of the four places finds an honest one behind those that are of no use.
    #[tokio::test]
    async fn another_node_stands_in_for_one_that_is_of_no_use() {
        let tries = [Silent, Stranger, OtherChain, Endless, Chatty, HangsUp].map(async |manners| {
            let of = [manners, manners, manners, Honest, Honest, Honest, Honest];
            let (_world, payout, _, public) = start(&of).await;
            let given = nodes(&[], &public).give(&payout, false).await;
            assert_eq!(given, Ok(()), "{manners:?}");
        });
        all(tries.into_iter()).await;
    }

    #[tokio::test]
    async fn without_any_node_it_is_tried_again_at_once() {
        let (_world, payout, net, public) = start(&[OtherChain, Honest, Honest]).await;
        let nowhere = ("host.invalid".to_string(), 1);
        let mut nodes = nodes(&[nowhere], &public[..1]);
        let nobody = Outcome::Nobody.into_result();
        assert_eq!(nodes.give(&payout, false).await, nobody);
        assert_eq!(nodes.give(&payout, false).await, nobody);
        assert_eq!(net.visits(), 2);
        nodes.public = public[1..].to_vec();
        assert_eq!(nodes.give(&payout, false).await, Ok(()));
    }

    #[tokio::test]
    async fn nodes_say_when_they_refuse_a_payout() {
        let (world, payout, net, public) = start(&[Honest; 5]).await;
        let nodes = nodes(&[], &public);
        let refused = Outcome::Refused.into_result();
        world.chain.ledger().refusal = Some("bad-txns".into());
        let started = Instant::now();
        assert_eq!(nodes.give(&payout, false).await, refused);
        // Nobody waits for the witness then.
        assert!(started.elapsed() < QUICK.give / 2);
        world.chain.ledger().refusal = None;
        // They are not asked again before a while has passed.
        let visits = net.visits();
        assert_eq!(nodes.give(&payout, false).await, refused);
        assert_eq!(net.visits(), visits);
        forget_when(&nodes, QUICK.again).await;
        assert_eq!(nodes.give(&payout, false).await, Ok(()));
        // One that takes it is enough.
        let (world, payout, _, public) = start(&[Honest; 4]).await;
        let own = start(&[Honest]).await;
        own.0.chain.ledger().refusal = Some("bad-txns".into());
        let nodes = self::nodes(&own.3, &public);
        assert_eq!(nodes.give(&payout, false).await, Ok(()));
        assert_eq!(world.chain.ledger().sent, [payout]);
        // One that has it could still pass it on.
        let (_world, payout, _, public) = start(&[Swallows; 4]).await;
        let mut nodes = self::nodes(&own.3, &public);
        nodes.times.give = Duration::from_millis(500);
        assert_eq!(nodes.give(&payout, false).await, not_shown());
    }

    #[tokio::test]
    async fn a_payout_that_is_out_is_seldom_given_again() {
        let (world, payout, net, public) = start(&[Honest; 4]).await;
        let mut nodes = nodes(&[], &public);
        nodes.times.give = Duration::from_millis(500);
        // Two who ask at the same time are answered with one attempt.
        let both = tokio::join!(nodes.give(&payout, false), nodes.give(&payout, false));
        assert_eq!(both, (Ok(()), Ok(())));
        until(|| net.visits() == 4).await;
        forget_when(&nodes, QUICK.again).await;
        assert_eq!(nodes.give(&payout, true).await, Ok(()));
        assert_eq!(net.visits(), 4);
        // After an hour nodes are asked again, and it does not matter that they say nothing.
        forget_when(&nodes, QUICK.again_when_out).await;
        net.forget();
        world.chain.forget(&payout.txid());
        world.chain.ledger().refusal = Some("missing".into());
        assert_eq!(nodes.give(&payout, true).await, Ok(()));
        until(|| net.visits() == 8).await;
        // It does matter when they refuse it, or when it was not out.
        for (was_out, refusal, given) in [
            (true, "spent", Outcome::Refused.into_result()),
            (false, "missing", not_shown()),
        ] {
            forget_when(&nodes, QUICK.again_when_out).await;
            world.chain.ledger().refusal = Some(refusal.into());
            assert_eq!(nodes.give(&payout, was_out).await, given);
        }
    }

    /// A chain server passed it on just before it went away.
    #[tokio::test]
    async fn a_payout_that_the_network_has_already_is_found_there() {
        let (_world, payout, net, public) = start(&[Honest; 4]).await;
        net.has(&payout);
        assert_eq!(nodes(&[], &public).give(&payout, false).await, Ok(()));
        assert!((0..4).all(|node| net.count(node, "tx") == 0));
    }

    /// Nodes that never answer a question about it still say it when it is new to them.
    #[tokio::test]
    async fn the_witness_need_not_be_asked() {
        let (_world, payout, _, public) = start(&[Honest; 4]).await;
        let mut nodes = nodes(&[], &public);
        nodes.times.ask = Duration::from_secs(3_600);
        assert_eq!(nodes.give(&payout, false).await, Ok(()));
    }

    #[tokio::test]
    async fn a_look_tells_how_many_answer_and_how_high_they_are() {
        let (_world, _, net, all) = start(&[Honest, Silent, Ahead, Honest, Honest]).await;
        let of = |nodes: &Nodes| {
            let seen = nodes.seen();
            let own = (seen.own_answering, seen.own_listed);
            (own, (seen.public_answering, seen.public_asked), seen.height)
        };
        let own_and_public = nodes(&all[..2], &all[2..]);
        assert_eq!(of(&own_and_public), ((0, 0), (0, 0), None));
        own_and_public.look().await;
        assert_eq!(of(&own_and_public), ((1, 2), (3, 3), Some(900_000)));
        // A greeting, and nothing about any transaction.
        for message in ["inv", "getdata", "tx"] {
            assert!((0..5).all(|node| net.count(node, message) == 0));
        }
        let nobody = nodes(&all[1..2], &[]);
        nobody.look().await;
        assert_eq!(of(&nobody), ((0, 1), (0, 0), None));
        // One of our own is enough, and of the public ones it takes two.
        for (own, public, is_well) in [
            (&all[..1], &all[1..2], true),
            (&all[..2], &all[2..], false),
            (&[], &all[2..4], true),
            (&[], &all[1..3], false),
        ] {
            let nodes = nodes(own, public);
            nodes.look().await;
            assert_eq!(nodes.seen().is_well(), is_well, "{:?}", nodes.seen());
        }
        // Of many public ones only a few are asked.
        let (_world, _, net, public) = start(&[Honest; 5]).await;
        nodes(&[], &public).look().await;
        assert_eq!(net.visits(), LOOK_AT);
    }

    #[tokio::test]
    async fn a_look_that_found_a_fault_is_repeated_soon() {
        let (_world, _, net, public) = start(&[Honest; 2]).await;
        let one = nodes(&[], &public[..1]);
        tokio::select! {
            () = one.keep_looking() => {}
            () = until(|| net.visits() > 3) => {}
        }
        let (before, both) = (net.visits(), nodes(&[], &public));
        let while_looking = timeout(Duration::from_millis(300), both.keep_looking());
        assert!(while_looking.await.is_err());
        assert_eq!(net.visits(), before + 2);
    }

    #[tokio::test]
    async fn mainnet_nodes_are_told_apart_too() {
        let mainnet = [
            ("BCH_NETWORK", "mainnet"),
            ("OPTN_HEDGE_FEE_RECIPIENT_1", ""),
            ("OPTN_HEDGE_FEE_RECIPIENT_2", ""),
        ];
        let (world, _) = world_with(&[Honest, OtherChain], &mainnet).await;
        let mut answers = Vec::new();
        for (host, port) in &world.app.config.public_nodes {
            let address = SocketAddr::new(host.parse().unwrap(), *port);
            for network in [Network::Mainnet, Network::Chipnet] {
                let met = meet(address, network, false, QUICK.meet).await;
                answers.push(met.is_ok());
            }
        }
        assert_eq!(answers, [true, false, false, false]);
    }

    #[tokio::test]
    async fn messages_are_written_and_read_as_the_protocol_wants() {
        let written = async |name, payload: &[u8]| {
            let mut written = Vec::new();
            let network = Network::Mainnet;
            write_message(&mut written, network, name, payload)
                .await
                .unwrap();
            written
        };
        let verack = "e3e1f3e876657261636b000000000000000000005df6e0e2";
        assert_eq!(hex::encode(written("verack", &[]).await), verack);
        let read = async |bytes: &[u8]| read_message(&mut &bytes[..], Network::Mainnet).await;
        let ping = written("ping", &[1, 2, 3]).await;
        assert_eq!(read(&ping).await, Ok(("ping".into(), vec![1, 2, 3])));
        assert!(read(&ping[..ping.len() - 1]).await.is_err());
        for place in [0, 20, 24] {
            let mut damaged = ping.clone();
            damaged[place] ^= 1;
            assert!(read(&damaged).await.is_err(), "{place}");
        }
        for (length, is_read) in [(MAX_MESSAGE_BYTES, true), (MAX_MESSAGE_BYTES + 1, false)] {
            let long = written("block", &vec![7; length]).await;
            assert_eq!(read(&long).await.is_ok(), is_read, "{length}");
        }
    }

    #[test]
    fn a_greeting_gives_away_nothing_but_the_time() {
        let own = greeting(false);
        assert_eq!(
            own.len(),
            4 + 8 + 8 + 26 + 26 + 8 + 1 + USER_AGENT.len() + 4 + 1
        );
        assert_eq!(own[20..72], [0; 52]);
        assert_eq!(height_in(&own), Some(0));
        assert_eq!((own.last(), greeting(true).last()), (Some(&0), Some(&1)));
        assert_ne!(own[72..80], greeting(false)[72..80]);
        // One without the last byte is as good, and one that ends before the height has none.
        let end = own.len();
        assert_eq!(height_in(&own[..end - 1]), Some(0));
        for length in [0, 80, 81, end - 2] {
            assert_eq!(height_in(&own[..length]), None, "{length}");
        }
    }

    #[test]
    fn the_words_of_a_node_are_short_and_plain() {
        let said = |words: &str| {
            let id = [0; 32];
            reason_in(&[&b"\x02tx\x10\x00"[..], words.as_bytes(), &id].concat())
        };
        assert_eq!(said("bad-txns"), "bad-txns");
        assert_eq!(said("a\n\x1b[31mb"), "a[31mb");
        assert_eq!(said(&"a".repeat(MAX_REASON + 1)).len(), MAX_REASON);
        assert_eq!(reason_in(&[0; 32]), "");
    }
}
