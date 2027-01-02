// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! A client for Nostr relays, with as much of NIP-01 as the copies of contract terms need. What a
//! relay says can be a lie, can be endless, and can stop in the middle.

use crate::electrum::in_short;
use crate::http::tls_connector;
use futures_util::{SinkExt, StreamExt};
use optn_core::crypto::{sha256, verify_bip340, Key};
use optn_core::{bail, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::task::coop::consume_budget;
use tokio::time::timeout;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{client_async_with_config, WebSocketStream};

/// For a connection, and for each question and each delivery. Tests can run on a computer that is busy
/// with a hundred others, and none of them waits for this to pass.
pub const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 120 } else { 10 });
/// Longest message read. An event with the copy of a contract has about 1,000 bytes.
const MAX_MESSAGE_BYTES: usize = 16 * 1024;
/// A relay that sends more than this in answer to one thing is hung up on.
const MAX_HEARD: usize = 1_000;

/// `wss://host[:port][/path]`. A relay on the same computer or network can do without TLS: `ws://`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayAddress {
    uri: Uri,
    pub host: String,
    pub port: u16,
    tls: bool,
}

impl RelayAddress {
    pub fn parse(text: &str) -> Result<RelayAddress> {
        let wrong = || {
            Error::new(format!(
                "A Nostr relay is written wss://host[:port][/path], got \"{text}\"."
            ))
        };
        let uri: Uri = text.parse().map_err(|_| wrong())?;
        let tls = match uri.scheme_str() {
            Some("wss") => true,
            Some("ws") => false,
            _ => return Err(wrong()),
        };
        // An IPv6 address stands in brackets.
        let host = uri.host().unwrap_or_default().trim_matches(['[', ']']);
        if host.is_empty() {
            return Err(wrong());
        }
        Ok(RelayAddress {
            host: host.to_ascii_lowercase(),
            port: uri.port_u16().unwrap_or(if tls { 443 } else { 80 }),
            tls,
            uri,
        })
    }
}

impl fmt::Display for RelayAddress {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        write!(out, "{}:{}", self.host, self.port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    /// The author.
    pub pubkey: String,
    pub created_at: i64,
    pub kind: u32,
    pub tags: Vec<Vec<String>>,
    pub content: String,
    sig: String,
}

/// The name of an author.
pub fn author_of(key: &Key) -> String {
    hex::encode(key.x_only_public_key())
}

impl Event {
    pub fn sign(
        author: &Key,
        created_at: i64,
        kind: u32,
        tags: Vec<Vec<String>>,
        content: String,
    ) -> Event {
        let mut event = Event {
            id: String::new(),
            pubkey: author_of(author),
            created_at,
            kind,
            tags,
            content,
            sig: String::new(),
        };
        let digest = event.digest();
        event.id = hex::encode(digest);
        event.sig = hex::encode(author.sign_bip340(&digest));
        event
    }

    /// The hash of everything that its author signs.
    fn digest(&self) -> [u8; 32] {
        let Event {
            pubkey,
            created_at,
            kind,
            tags,
            content,
            ..
        } = self;
        sha256(
            json!([0, pubkey, created_at, kind, tags, content])
                .to_string()
                .as_bytes(),
        )
    }

    fn is_signed(&self) -> bool {
        let digest = self.digest();
        let bytes = |text: &str| hex::decode(text).unwrap_or_default();
        let (Ok(author), Ok(signature)) =
            (bytes(&self.pubkey).try_into(), bytes(&self.sig).try_into())
        else {
            return false;
        };
        self.id == hex::encode(digest) && verify_bip340(&author, &digest, &signature)
    }

    /// The value of its first tag with this name.
    pub fn tag(&self, name: &str) -> Option<&str> {
        let mut tags = self.tags.iter();
        let tag = tags.find(|tag| tag.first().is_some_and(|first| first == name))?;
        tag.get(1).map(String::as_str)
    }
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

pub struct Relay {
    pub address: RelayAddress,
    tls: TlsConnector,
    patience: Duration,
}

/// An open connection to a relay.
pub struct Talk {
    socket: WebSocketStream<Box<dyn Stream>>,
    patience: Duration,
    /// Every question gets a number, so that a late answer to one is not taken for one to the next.
    questions: usize,
}

async fn within<T>(patience: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    let late = |_| Err(Error::new("no answer in time"));
    timeout(patience, work).await.unwrap_or_else(late)
}

fn failed(error: impl fmt::Display) -> Error {
    Error::new(error.to_string())
}

/// What a relay gave as its reason. It goes to the log, so it stays short and on one line.
fn reason(words: Option<&Value>) -> String {
    let words = words.and_then(Value::as_str).unwrap_or_default();
    format!("{:?}", in_short(words).to_string())
}

impl Relay {
    pub fn new(address: RelayAddress) -> Relay {
        Relay {
            address,
            tls: tls_connector(),
            patience: PATIENCE,
        }
    }

    pub async fn meet(&self) -> Result<Talk> {
        let RelayAddress {
            uri,
            host,
            port,
            tls,
        } = &self.address;
        within(self.patience, async {
            let stream = TcpStream::connect((host.as_str(), *port)).await;
            let stream = stream.map_err(failed)?;
            stream.set_nodelay(true).ok();
            let stream: Box<dyn Stream> = if *tls {
                let name = ServerName::try_from(host.clone()).map_err(failed)?;
                Box::new(self.tls.connect(name, stream).await.map_err(failed)?)
            } else {
                Box::new(stream)
            };
            let limits = WebSocketConfig::default()
                .max_message_size(Some(MAX_MESSAGE_BYTES))
                .max_frame_size(Some(MAX_MESSAGE_BYTES));
            let (socket, _) = client_async_with_config(uri, stream, Some(limits))
                .await
                .map_err(failed)?;
            Ok(Talk {
                socket,
                patience: self.patience,
                questions: 0,
            })
        })
        .await
    }
}

impl Talk {
    /// What the relay shows of this author when it is asked with the filter. It can send anything, so
    /// only what the author signed is kept. Whether that fits the filter is for the caller to see.
    pub async fn ask(&mut self, author: &str, mut filter: Value) -> Result<Vec<Event>> {
        filter["authors"] = json!([author]);
        self.questions += 1;
        let number = self.questions.to_string();
        within(self.patience, async {
            self.say(&json!(["REQ", number, filter])).await?;
            let mut events = Vec::new();
            for _ in 0..MAX_HEARD {
                let said = self.hear().await?;
                if said.get(1) != Some(&json!(number)) {
                    continue;
                }
                match said[0].as_str() {
                    Some("EVENT") => events.extend(said.get(2).and_then(|event| {
                        let event = Event::deserialize(event).ok();
                        event.filter(|event| event.pubkey == author && event.is_signed())
                    })),
                    Some("EOSE") => {
                        self.say(&json!(["CLOSE", number])).await?;
                        return Ok(events);
                    }
                    Some("CLOSED") => bail!("it does not answer: {}", reason(said.get(2))),
                    _ => {}
                }
            }
            bail!("it talks without end")
        })
        .await
    }

    /// Hands events over and waits for an answer to each. Returns why the relay refused one, if it
    /// did.
    pub async fn give(&mut self, events: &[Event]) -> Result<Option<Error>> {
        within(self.patience, async {
            for event in events {
                self.say(&json!(["EVENT", event])).await?;
            }
            let mut left: HashSet<&str> = events.iter().map(|event| event.id.as_str()).collect();
            let mut refusal = None;
            for _ in 0..MAX_HEARD {
                if left.is_empty() {
                    return Ok(refusal);
                }
                let said = self.hear().await?;
                let id = said.get(1).and_then(Value::as_str).unwrap_or_default();
                let is_answer = said.first().is_some_and(|word| word == "OK") && left.remove(id);
                if is_answer && said.get(2) != Some(&Value::Bool(true)) {
                    let reason = reason(said.get(3));
                    refusal = Some(Error::new(format!("it refuses an event: {reason}")));
                }
            }
            bail!("it talks without end")
        })
        .await
    }

    async fn say(&mut self, words: &Value) -> Result<()> {
        let message = Message::text(words.to_string());
        self.socket.send(message).await.map_err(failed)
    }

    /// The next thing it says, which is a list that begins with a word. Anything else, such as a
    /// ping, is an empty list, so that whoever listens counts that as well.
    async fn hear(&mut self) -> Result<Vec<Value>> {
        // One reading of the socket can bring a hundred of them. The other tasks do not wait for all.
        consume_budget().await;
        let hung_up = || Error::new("it hung up");
        match self.socket.next().await.ok_or_else(hung_up)? {
            Ok(Message::Text(text)) => Ok(serde_json::from_str(&text).unwrap_or_default()),
            Ok(Message::Close(_)) | Err(tungstenite::Error::ConnectionClosed) => Err(hung_up()),
            Ok(_) => Ok(Vec::new()),
            Err(error) => Err(failed(error)),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, MutexGuard};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum Manners {
        Honest,
        /// Never says anything.
        Silent,
        /// Is something else altogether.
        Stranger,
        /// Hangs up as soon as it is to do something.
        HangsUp,
        /// Takes no event.
        Refuses,
        /// Takes two events from each visitor and refuses the others.
        Stingy,
        /// Takes every event and shows none.
        Forgets,
        /// Shows all that it has, whatever it is asked for.
        ShowsAll,
        /// Shows its events to members only.
        WantsLogin,
        /// Talks all the time, but never to the point.
        Chatty,
        /// Knocks all the time and says nothing.
        Pings,
        /// Sends more at once than anybody wants to read.
        Endless,
        /// Sends the same copy almost up to the frame limit and ignores filters.
        Repeats,
    }
    use Manners::*;

    /// A relay on this computer.
    pub struct TestRelay {
        pub url: String,
        state: Arc<Mutex<State>>,
    }

    pub struct State {
        pub manners: Manners,
        pub events: Vec<Event>,
        /// Maximum events returned per `REQ`, if capped below the filter's `limit`.
        pub page_limit: Option<usize>,
        /// How often somebody came by, and how many events they brought.
        pub visits: usize,
        pub given: usize,
    }

    impl TestRelay {
        pub async fn start(manners: Manners) -> TestRelay {
            let door = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}", door.local_addr().unwrap());
            let state = Arc::new(Mutex::new(State {
                manners,
                events: Vec::new(),
                page_limit: None,
                visits: 0,
                given: 0,
            }));
            let shared = state.clone();
            tokio::spawn(async move {
                while let Ok((visitor, _)) = door.accept().await {
                    tokio::spawn(serve(visitor, shared.clone()));
                }
            });
            TestRelay { url, state }
        }

        pub fn state(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap()
        }

        /// A connection from somebody who has as much time as it takes.
        async fn meet(&self) -> Result<Talk> {
            let relay = Relay::new(RelayAddress::parse(&self.url).unwrap());
            relay.meet().await
        }
    }

    async fn serve(visitor: TcpStream, state: Arc<Mutex<State>>) {
        let manners = {
            let mut state = state.lock().unwrap();
            state.visits += 1;
            state.manners
        };
        if manners == Stranger {
            let mut visitor = visitor;
            let refusal = b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";
            let _ = tokio::io::AsyncWriteExt::write_all(&mut visitor, refusal).await;
            return;
        }
        let mut socket = accept_async(visitor).await.unwrap();
        let mut taken = 0;
        while let Some(Ok(message)) = socket.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            let said: Value = serde_json::from_str(&text).unwrap();
            let mut answers = vec![json!(["NOTICE", "hello"]), json!(["AUTH", "challenge"])];
            match (said[0].as_str().unwrap(), manners) {
                (_, Silent) => continue,
                (_, HangsUp) => return,
                (_, Chatty | Pings) => {
                    let again = match manners {
                        Pings => Message::Ping(Default::default()),
                        _ => Message::text("[\"NOTICE\", \"and another thing\"]"),
                    };
                    while socket.send(again.clone()).await.is_ok() {}
                    return;
                }
                (_, Endless) => answers = vec![json!("x".repeat(MAX_MESSAGE_BYTES))],
                ("EVENT", _) => {
                    let event = Event::deserialize(&said[1]).unwrap();
                    assert!(event.is_signed());
                    let id = event.id.clone();
                    let is_taken = manners != Refuses && (manners != Stingy || taken < 2);
                    taken += usize::from(is_taken);
                    let mut state = state.lock().unwrap();
                    state.given += 1;
                    if is_taken && manners != Forgets {
                        // An event takes the place of the one before it under the same tag.
                        let (author, tag) =
                            (event.pubkey.clone(), event.tag("d").map(str::to_string));
                        let is_other =
                            |e: &Event| e.pubkey != author || e.tag("d") != tag.as_deref();
                        state.events.retain(is_other);
                        state.events.push(event);
                    }
                    let reason = if is_taken { "" } else { "blocked: not here" };
                    answers.push(json!(["OK", id, is_taken, reason]));
                }
                ("REQ", WantsLogin) => {
                    answers.push(json!(["CLOSED", said[1], "auth-required: members only"]));
                }
                ("REQ", Repeats) => {
                    let state = state.lock().unwrap();
                    if let Some(first) = state.events.first() {
                        let copies = std::iter::repeat_n(first, MAX_HEARD - 5);
                        answers.extend(copies.map(|event| json!(["EVENT", said[1], event])));
                    }
                    answers.push(json!(["EOSE", said[1]]));
                }
                ("REQ", _) => {
                    let allows = |name: &str, value: Value| {
                        let wanted = said[2][name].as_array();
                        wanted.is_none_or(|wanted| wanted.contains(&value))
                    };
                    let until = said[2]["until"].as_i64();
                    let limit = said[2]["limit"].as_u64().map(|n| n as usize);
                    let is_wanted = |event: &&Event| {
                        manners == ShowsAll
                            || allows("authors", json!(event.pubkey))
                                && allows("kinds", json!(event.kind))
                                && allows("#d", json!(event.tag("d")))
                                && until.is_none_or(|until| event.created_at <= until)
                    };
                    let state = state.lock().unwrap();
                    let cap = match (limit, state.page_limit) {
                        (Some(asked), Some(capped)) => asked.min(capped),
                        (Some(asked), None) => asked,
                        (None, Some(capped)) => capped,
                        (None, None) => usize::MAX,
                    };
                    let mut events: Vec<_> = state.events.iter().filter(is_wanted).collect();
                    events.sort_by_key(|a| std::cmp::Reverse(a.created_at));
                    events.truncate(cap);
                    answers.extend(
                        events
                            .into_iter()
                            .map(|event| json!(["EVENT", said[1], event])),
                    );
                    answers.push(json!(["EOSE", said[1]]));
                }
                // Some relays confirm the end of a question. That is no answer to the next one.
                ("CLOSE", _) => answers.push(json!(["CLOSED", said[1], ""])),
                _ => continue,
            }
            for answer in answers {
                if socket
                    .send(Message::text(answer.to_string()))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    }

    fn event_of(author: u8, tag: &str) -> Event {
        let author = Key::from_secret(&[author; 32]).unwrap();
        let tags = vec![vec!["d".to_string(), tag.to_string()]];
        Event::sign(&author, 1_760_000_000, 30_078, tags, "content".to_string())
    }

    fn event(tag: &str) -> Event {
        event_of(5, tag)
    }

    /// The event was made with nostr-tools 2.26.1.
    #[test]
    fn events_are_those_of_other_programs() {
        let made: Event = serde_json::from_str(r#"{"kind":30078,"created_at":1760000000,"tags":[["d","abababababababababababababababababababababababababababababababab"],["expiration","1794560000"]],"content":"AQID+/== \"quoted\" \\ back\nline\ttab é","pubkey":"4f355bdcb7cc0af728ef3cceb9615d90684bb5b2ca5f859ab0f0b704075871aa","id":"d7f57063129c73227b27569fe80fab8e7feb7d06f9466351801dc1b2d39e82d5","sig":"9e22e8e05518d4376c20fdd19d13655b9e86dd33c201175bd4ce7093357c3d867250ae8387fd7b5859b1dc02583d1188d983bdc3739908ee73c3acfe04f86448"}"#).unwrap();
        assert!(made.is_signed());
        assert_eq!(made.tag("expiration"), Some("1794560000"));
        assert_eq!(made.tag("e"), None);
        let author = Key::from_secret(&[0x11; 32]).unwrap();
        let (tags, content) = (made.tags.clone(), made.content.clone());
        let ours = Event::sign(&author, made.created_at, made.kind, tags, content);
        assert_eq!((&ours.id, &ours.pubkey), (&made.id, &made.pubkey));
        assert!(ours.is_signed());

        let changes: [fn(&mut Event); 7] = [
            |event| event.id = event.id.replace('d', "e"),
            |event| event.pubkey = event.pubkey.replace('4', "5"),
            |event| event.created_at += 1,
            |event| event.kind += 1,
            |event| event.tags[0][1].push('0'),
            |event| event.content.push('0'),
            |event| event.sig.truncate(126),
        ];
        for (number, change) in changes.iter().enumerate() {
            let mut changed = made.clone();
            change(&mut changed);
            assert!(!changed.is_signed(), "change {number}");
        }
    }

    #[test]
    fn relays_are_written_as_addresses() {
        let parse = |text| {
            let relay = RelayAddress::parse(text)?;
            Ok::<_, Error>((relay.host, relay.port, relay.tls))
        };
        let of = |host: &str, port, tls| Ok((host.to_string(), port, tls));
        assert_eq!(parse("wss://nos.lol"), of("nos.lol", 443, true));
        assert_eq!(parse("wss://nos.lol:444/nostr"), of("nos.lol", 444, true));
        assert_eq!(parse("ws://Relay"), of("relay", 80, false));
        assert_eq!(parse("ws://[::1]:7000/"), of("::1", 7_000, false));
        for wrong in [
            "",
            "nos.lol",
            "nos.lol:443",
            "https://nos.lol",
            "wss://",
            "wss:nos.lol",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }

    #[tokio::test]
    async fn a_relay_takes_events_and_shows_them() {
        let relay = TestRelay::start(Honest).await;
        let events = [event("one"), event("two"), event("three")];
        let mut talk = relay.meet().await.unwrap();
        assert_eq!(talk.give(&events).await, Ok(None));
        let [one, mut two, three] = events;
        // However many events strangers publish under the same tag.
        let strangers = vec![event_of(6, "one"); MAX_HEARD];
        relay.state().events.splice(0..0, strangers);
        let filter = json!({"#d": ["one", "three", "four"]});
        let shown = talk.ask(&one.pubkey, filter.clone()).await;
        assert_eq!(shown, Ok(vec![one.clone(), three.clone()]));
        // Nobody can put words into the mouth of an author, and nobody else was asked for.
        two.content = "other content".to_string();
        let relay = TestRelay::start(ShowsAll).await;
        relay.state().events = vec![event_of(6, "one"), one.clone(), two, three.clone()];
        let mut talk = relay.meet().await.unwrap();
        let shown = talk.ask(&one.pubkey, filter).await;
        assert_eq!(shown, Ok(vec![one, three]));
    }

    #[tokio::test]
    async fn a_relay_pages_newest_first_by_until_and_limit() {
        let author = Key::from_secret(&[5; 32]).unwrap();
        let at = |seconds, tag: &str| {
            let tags = vec![vec!["d".to_string(), tag.to_string()]];
            Event::sign(&author, seconds, 30_078, tags, "content".to_string())
        };
        let events = [at(100, "a"), at(300, "c"), at(200, "b"), at(200, "b2")];
        let relay = TestRelay::start(Honest).await;
        relay.state().events = events.to_vec();
        let mut talk = relay.meet().await.unwrap();
        let pubkey = author_of(&author);
        let first = talk
            .ask(&pubkey, json!({"kinds": [30_078], "limit": 2}))
            .await
            .unwrap();
        assert_eq!(
            first.iter().map(|e| e.created_at).collect::<Vec<_>>(),
            [300, 200]
        );
        let next = talk
            .ask(
                &pubkey,
                json!({"kinds": [30_078], "until": 200, "limit": 10}),
            )
            .await
            .unwrap();
        assert_eq!(
            next.iter().map(|e| e.created_at).collect::<Vec<_>>(),
            [200, 200, 100]
        );
        // A relay can cap pages below the asked limit.
        relay.state().page_limit = Some(1);
        let capped = talk
            .ask(&pubkey, json!({"kinds": [30_078], "limit": 10}))
            .await
            .unwrap();
        assert_eq!(capped.len(), 1);
        assert_eq!(capped[0].created_at, 300);

        // A hostile relay can repeat the same event almost up to the frame limit.
        let hostile = TestRelay::start(Repeats).await;
        hostile.state().events = vec![events[0].clone()];
        let mut talk = hostile.meet().await.unwrap();
        let repeated = talk
            .ask(&pubkey, json!({"kinds": [30_078], "until": 50, "limit": 5}))
            .await
            .unwrap();
        assert!(repeated.len() > 900);
        assert!(repeated.iter().all(|e| e.id == events[0].id));
    }

    #[tokio::test]
    async fn a_refusal_does_not_hide_what_was_taken() {
        for (manners, taken) in [(Stingy, 2), (Refuses, 0)] {
            let relay = TestRelay::start(manners).await;
            let mut talk = relay.meet().await.unwrap();
            let refusal = Error::new("it refuses an event: \"blocked: not here\"");
            let given = talk.give(&["one", "two", "three", "four"].map(event)).await;
            assert_eq!(given, Ok(Some(refusal)));
            let state = relay.state();
            assert_eq!((state.given, state.events.len()), (4, taken));
        }
    }

    #[tokio::test]
    async fn a_relay_with_bad_manners_costs_little_time() {
        for (manners, what) in [
            (Stranger, "HTTP error: 503 Service Unavailable"),
            (HangsUp, ""),
            (Chatty, "it talks without end"),
            (Pings, "it talks without end"),
            (Endless, "Space limit exceeded"),
        ] {
            let relay = TestRelay::start(manners).await;
            let work = async { relay.meet().await?.give(&[event("one")]).await };
            let error = work.await.unwrap_err().to_string();
            assert!(error.contains(what), "{manners:?}: {error}");
        }
        for (manners, what) in [
            (HangsUp, ""),
            (
                WantsLogin,
                "it does not answer: \"auth-required: members only\"",
            ),
            (Chatty, "it talks without end"),
            (Pings, "it talks without end"),
        ] {
            let relay = TestRelay::start(manners).await;
            let mut talk = relay.meet().await.unwrap();
            let error = talk.ask("", json!({})).await.unwrap_err().to_string();
            assert!(error.contains(what), "{manners:?}: {error}");
        }
        // Nobody waits forever for one that says nothing.
        let relay = TestRelay::start(Silent).await;
        let mut talk = relay.meet().await.unwrap();
        talk.patience = Duration::from_millis(50);
        let late = Error::new("no answer in time");
        assert_eq!(talk.ask("", json!({})).await, Err(late.clone()));
        assert_eq!(talk.give(&[event("one")]).await, Err(late.clone()));
        let door = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", door.local_addr().unwrap());
        let mut nobody = Relay::new(RelayAddress::parse(&url).unwrap());
        nobody.patience = talk.patience;
        assert_eq!(nobody.meet().await.err(), Some(late));
    }
}
