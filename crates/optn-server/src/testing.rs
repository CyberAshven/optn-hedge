// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What the tests share: a chain, an oracle, traders with wallets, and servers
//! on top of them.

use crate::app::App;
use crate::auction::SubmitOrderRequest;
use crate::chain::{Chain, HistoryItem, Nft, Tip, Utxo};
use crate::config::Config;
use crate::electrum::{ChainServers, NotSent};
use crate::funding::{FundingInputsRequest, FundingSignatureRequest};
use crate::http::Http;
use crate::offers::SubmitOfferRequest;
use crate::orderbook::{CreateOfferRequest, TakeRequest};
use crate::prices::OraclePrice;
use crate::records::{OptionRecord, SeriesOrder, SpotRecord};
use crate::store::Store;
use axum::Router;
use optn_core::address::{address_to_locking_bytecode, p2pkh_address, Network};
use optn_core::crypto::{hash160, sha256, Key};
use optn_core::draft::{Draft, Holding, WalletCoin, TOKEN_OUTPUT_SATOSHIS};
use optn_core::funding::is_p2pkh;
use optn_core::offer_series::{OnchainOffer, PrepareOfferRequest};
use optn_core::option::{
    build_offers, build_take, EarlyEnd, OptionCoin, OptionKind, OptionTerms, PUT_SATOSHIS,
};
use optn_core::oracle::{parse_price_message, SignedPrice};
use optn_core::script::{p2sh32_locking_bytecode, read_pushes};
use optn_core::series::funding_inputs_signing_digest;
use optn_core::spot::{build_fill, build_order, SpotFill, SpotSide, SpotTerms};
use optn_core::tokens::dollar_tokens;
use optn_core::tx::{
    Assets, TokenAmount, Transaction, TxInput, TxOutput, SEQUENCE_FINAL, SIGHASH_ALL_UTXOS_FORKID,
};
use optn_core::types::{Contract, Mode, Side};
use optn_core::{bail, Error, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Debug;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::time::{sleep, timeout};

/// When the oracle signed its first price, 400.00 USD.
pub const START: i64 = 1_760_000_000;
pub const DAY: i64 = 86_400;
pub const WEEK: i64 = 7 * DAY;
/// The series the tests trade in.
pub const SERIES: &str = "USD-HEDGE-7D";
/// Coins the tests trade with, 2 BCH each.
pub const COIN: i64 = 200_000_000;
const NETWORK: Network = Network::Chipnet;
/// A sequence number with the first bit asks for no age, and with the second for one in
/// time (BIP68). Each step of it is 512 seconds.
const NO_AGE: u32 = 1 << 31;
const AGE_IN_TIME: u32 = 1 << 22;
/// Locktimes from here on are times, not heights.
const FIRST_LOCK_TIME: u32 = 500_000_000;

/// Waits for what goes on by itself: the count becomes the wanted one, or the test fails with
/// what it is after longer than anything on this computer takes.
pub async fn becomes<T: PartialEq + Debug>(count: impl Fn() -> T, wanted: T) {
    let is_so = async {
        while count() != wanted {
            sleep(Duration::from_millis(5)).await;
        }
    };
    let _ = timeout(Duration::from_secs(20), is_so).await;
    assert_eq!(count(), wanted);
}

pub async fn until(is_so: impl Fn() -> bool) {
    becomes(is_so, true).await;
}

// ---------------------------------------------------------------------------
// The chain

/// Coins and history follow from the list of transactions.
#[derive(Default)]
pub struct Ledger {
    /// With the height of their block, 0 while in none.
    transactions: Vec<(Transaction, i64)>,
    pub tip: Tip,
    /// The time of the network at the blocks whose height somebody asks for, if not that of the tip.
    block_times: HashMap<i64, i64>,
    /// Why every broadcast is refused.
    pub refusal: Option<String>,
    /// A broadcast arrives, but its answer gets lost.
    pub loses_answers: bool,
    /// The chain server goes away once it has taken a transaction.
    pub leaves_after_sending: bool,
    /// The chain servers answer questions, but none of them can send anything.
    pub cannot_send: bool,
    /// No question gets an answer.
    pub offline: bool,
    /// How many transactions its index has, if not all. The index knows which
    /// coins and which history belong to a script.
    pub indexed: Option<usize>,
    /// A transaction that one chain server shows and no other one has.
    pub made_up: Option<String>,
    /// What a chain server lists as the commitment of every NFT, if not the truth.
    pub listed_commitment: Option<String>,
    /// What a chain server lists as the satoshi value of every UTXO, if not the truth.
    pub listed_satoshis: Option<i64>,
    /// What a chain server lists as the vout of every UTXO, if not the truth.
    pub listed_vout: Option<u32>,
    /// Transactions sent from here, oldest first.
    pub sent: Vec<Transaction>,
    /// How many the chain servers were to send, with the refused ones.
    pub attempts: usize,
    /// How many questions were asked, with those nobody answered.
    pub asked: usize,
    /// How often the servers were looked at.
    pub looks: usize,
    /// How many wait for an answer now, and the most that ever did at once.
    pub waiting: (usize, usize),
}

/// The NFT on an output, whose commitment is shorter than 253 bytes.
fn nft_on(output: &TxOutput) -> Option<Nft> {
    output.contents().err()?;
    let field = &output.locking_field;
    let mut category = field[1..33].to_vec();
    category.reverse();
    let has_commitment = field[33] & 0x40 != 0;
    let length = usize::from(field[34]) * usize::from(has_commitment);
    Some(Nft {
        category: hex::encode(category),
        commitment_hex: hex::encode(&field[35..35 + length]),
    })
}

#[derive(Default)]
pub struct FakeChain(Mutex<Ledger>);

impl FakeChain {
    pub fn ledger(&self) -> MutexGuard<'_, Ledger> {
        self.0.lock().unwrap()
    }

    fn online(&self) -> Result<MutexGuard<'_, Ledger>> {
        let mut ledger = self.ledger();
        ledger.asked += 1;
        if ledger.offline {
            bail!("chain server offline");
        }
        Ok(ledger)
    }

    pub fn has_coins(&self, locking_bytecode: &[u8]) -> Result<bool> {
        Ok(!self.utxos(locking_bytecode)?.is_empty())
    }

    pub fn utxos(&self, locking_bytecode: &[u8]) -> Result<Vec<Utxo>> {
        let ledger = self.online()?;
        let indexed = ledger.index();
        let mut coins = Vec::new();
        for (transaction, height) in indexed {
            let txid = transaction.txid();
            for (vout, output) in transaction.outputs.iter().enumerate() {
                // A coin with a token is listed under its script without the token.
                let pays = output.locking_field.ends_with(locking_bytecode);
                let outpoint = format!("{txid}:{vout}");
                if pays && !is_spent(indexed, &outpoint) {
                    coins.push(Utxo {
                        txid: txid.clone(),
                        vout: ledger.listed_vout.unwrap_or(vout as u32),
                        satoshis: ledger.listed_satoshis.unwrap_or(output.value as i64),
                        height: *height,
                        token: output.contents().ok().and_then(|(held, _)| held.token),
                        nft: nft_on(output).map(|nft| Nft {
                            commitment_hex: (ledger.listed_commitment.clone())
                                .unwrap_or(nft.commitment_hex),
                            ..nft
                        }),
                    });
                }
            }
        }
        Ok(coins)
    }

    pub fn history(&self, locking_bytecode: &[u8]) -> Result<Vec<HistoryItem>> {
        let ledger = self.online()?;
        let pays = |output: &TxOutput| output.locking_field.ends_with(locking_bytecode);
        let spends = |input: &TxInput| ledger.output(&input.outpoint()).is_some_and(pays);
        Ok(ledger
            .index()
            .iter()
            .filter(|(t, _)| t.outputs.iter().any(pays) || t.inputs.iter().any(spends))
            .map(|(transaction, height)| HistoryItem {
                txid: transaction.txid(),
                height: *height,
            })
            .collect())
    }

    pub fn transaction(&self, txid: &str) -> Result<Transaction> {
        let ledger = self.online()?;
        let found = ledger.transactions.iter().find(|(t, _)| t.txid() == txid);
        found
            .map(|(transaction, _)| transaction.clone())
            .ok_or_else(|| Error::new("No such mempool or blockchain transaction."))
    }

    /// Lets others ask before the answer comes.
    pub async fn take_a_moment(&self) {
        let (now, most) = self.ledger().waiting;
        self.ledger().waiting = (now + 1, most.max(now + 1));
        tokio::task::yield_now().await;
        self.ledger().waiting.0 -= 1;
    }

    pub fn is_unspent(&self, outpoint: &str) -> Result<bool> {
        let ledger = self.online()?;
        let indexed = ledger.index();
        let (txid, vout) = outpoint.split_once(':').unwrap();
        let vout = vout.parse::<usize>().unwrap();
        let mut found = indexed.iter().filter(|(t, _)| t.txid() == txid);
        Ok(found.any(|(t, _)| vout < t.outputs.len()) && !is_spent(indexed, outpoint))
    }

    pub fn has(&self, txid: &str) -> Result<bool> {
        let ledger = self.online()?;
        let is_there = ledger.transactions.iter().any(|(t, _)| t.txid() == txid);
        Ok(is_there && ledger.made_up.as_deref() != Some(txid))
    }

    pub fn tip(&self) -> Result<Tip> {
        Ok(self.online()?.tip)
    }

    pub fn median_time_past(&self, height: i64) -> Result<i64> {
        Ok(self.online()?.time_at(height))
    }

    /// One server, which is well as long as it answers.
    pub fn servers(&self) -> ChainServers {
        let ledger = self.ledger();
        ChainServers {
            listed: 1,
            answering: usize::from(!ledger.offline),
            height: (!ledger.offline).then_some(ledger.tip.height),
        }
    }

    pub fn broadcast(&self, transaction: &Transaction) -> std::result::Result<(), NotSent> {
        let not_sent = |reason, is_refused| Err(NotSent { reason, is_refused });
        let mut ledger = match self.online() {
            Ok(ledger) => ledger,
            Err(reason) => return not_sent(reason, false),
        };
        ledger.attempts += 1;
        if ledger.cannot_send {
            return not_sent(Error::new("my node is away"), false);
        }
        if let Err(reason) = ledger.take(transaction) {
            return not_sent(reason, true);
        }
        ledger.offline = ledger.leaves_after_sending;
        if ledger.loses_answers {
            return not_sent(Error::new("no answer"), false);
        }
        Ok(())
    }

    /// Puts a transaction on the chain that no server sent, and returns its id.
    pub fn add(&self, transaction: Transaction) -> String {
        let txid = transaction.txid();
        self.ledger().transactions.push((transaction, 0));
        txid
    }

    /// The index misses everything that is sent from now on.
    pub fn stop_index(&self) {
        let mut ledger = self.ledger();
        ledger.indexed = Some(ledger.transactions.len());
    }

    pub fn confirm(&self, txid: &str) {
        let mut ledger = self.ledger();
        let mut transactions = ledger.transactions.iter_mut();
        transactions.find(|(t, _)| t.txid() == txid).unwrap().1 = 900_000;
    }

    /// Puts a transaction into a block now, so that the age of its coins counts from here.
    pub fn confirm_now(&self, txid: &str) {
        let mut ledger = self.ledger();
        let height = 800_000 + 2 * ledger.block_times.len() as i64;
        let now = ledger.tip.median_time_past;
        ledger.block_times.insert(height - 1, now);
        let mut transactions = ledger.transactions.iter_mut();
        transactions.find(|(t, _)| t.txid() == txid).unwrap().1 = height;
    }

    /// Takes a transaction away, as if another one had replaced it.
    pub fn forget(&self, txid: &str) -> Transaction {
        let mut ledger = self.ledger();
        let mut transactions = ledger.transactions.iter();
        let index = transactions.position(|(t, _)| t.txid() == txid).unwrap();
        ledger.transactions.remove(index).0
    }

    pub fn balance(&self, address: &str) -> i64 {
        let coins = self.utxos(&script_of(address)).unwrap();
        coins.iter().map(|coin| coin.satoshis).sum()
    }
}

fn is_spent(transactions: &[(Transaction, i64)], outpoint: &str) -> bool {
    let mut inputs = transactions.iter().flat_map(|(t, _)| &t.inputs);
    inputs.any(|input| input.outpoint() == outpoint)
}

impl Ledger {
    /// The transactions its index has.
    fn index(&self) -> &[(Transaction, i64)] {
        &self.transactions[..self.indexed.unwrap_or(self.transactions.len())]
    }

    fn time_at(&self, height: i64) -> i64 {
        let known = self.block_times.get(&height);
        known.copied().unwrap_or(self.tip.median_time_past)
    }

    /// Whether the coin of an input is as old as its sequence number says.
    fn is_old_enough(&self, input: &TxInput) -> bool {
        if input.sequence & NO_AGE != 0 || input.sequence & AGE_IN_TIME == 0 {
            return true;
        }
        let from = hex::encode(input.prev_txid);
        let parent = self.transactions.iter().find(|(t, _)| t.txid() == from);
        let since = match parent.map_or(0, |(_, height)| *height) {
            0 => self.tip.median_time_past,
            height => self.time_at(height - 1),
        };
        let age = 512 * i64::from(input.sequence & 0xffff);
        since + age <= self.tip.median_time_past
    }

    fn output(&self, outpoint: &str) -> Option<&TxOutput> {
        let (txid, vout) = outpoint.split_once(':')?;
        let (transaction, _) = self.transactions.iter().find(|(t, _)| t.txid() == txid)?;
        transaction.outputs.get(vout.parse::<usize>().ok()?)
    }

    /// What a node does with a transaction that is new to it.
    pub fn take(&mut self, transaction: &Transaction) -> Result<()> {
        if let Some(reason) = &self.refusal {
            bail!("{reason}");
        }
        self.check(transaction)?;
        self.transactions.push((transaction.clone(), 0));
        self.sent.push(transaction.clone());
        Ok(())
    }

    /// What a node checks, except that it does not run contracts: of those only
    /// the script is compared with its hash. The tests of `optn-core` run the
    /// same transactions through a Bitcoin Cash VM.
    fn check(&self, transaction: &Transaction) -> Result<()> {
        let mut sources = Vec::new();
        let mut spent = HashSet::new();
        for input in &transaction.inputs {
            let outpoint = input.outpoint();
            if !spent.insert(outpoint.clone()) {
                bail!("bad-txns-inputs-duplicate");
            }
            let is_real = |(t, _): &&(Transaction, i64)| Some(t.txid()) != self.made_up;
            let mut real = self.transactions.iter().filter(is_real);
            if real.any(|(t, _)| t.inputs.iter().any(|i| i.outpoint() == outpoint)) {
                bail!("txn-mempool-conflict");
            }
            match self.output(&outpoint) {
                Some(output) => sources.push(output.clone()),
                None => bail!("bad-txns-inputs-missingorspent"),
            }
        }
        let locktime = transaction.locktime;
        if locktime >= FIRST_LOCK_TIME && i64::from(locktime) >= self.tip.median_time_past {
            bail!("bad-txns-nonfinal");
        }
        if !transaction.inputs.iter().all(|i| self.is_old_enough(i)) {
            bail!("non-BIP68-final");
        }
        let sum = |outputs: &[TxOutput]| outputs.iter().map(TxOutput::sats).sum::<i128>();
        let fee = sum(&sources) - sum(&transaction.outputs);
        if fee < transaction.encode().len() as i128 {
            bail!("min relay fee not met");
        }
        let (put_in, taken_out) = (tokens(&sources)?, tokens(&transaction.outputs)?);
        for (category, amount) in taken_out {
            if put_in.get(&category).is_none_or(|held| *held < amount) {
                bail!("bad-txns-token-in-belowout");
            }
        }
        for (index, source) in sources.iter().enumerate() {
            let locking = match source.contents() {
                Ok((_, locking)) => locking,
                Err(_) => source.nft_contents()?.2,
            };
            if is_p2pkh(locking) {
                transaction.verify_p2pkh_input(index, &sources)?;
                continue;
            }
            let pushes = read_pushes(&transaction.inputs[index].unlocking_bytecode)?;
            let script = pushes.last().map(|script| p2sh32_locking_bytecode(script));
            if script.as_deref() != Some(locking) {
                bail!("mandatory-script-verify-flag-failed");
            }
        }
        Ok(())
    }
}

/// How many of each token the outputs hold.
fn tokens(outputs: &[TxOutput]) -> Result<BTreeMap<String, i128>> {
    let mut held = BTreeMap::new();
    for output in outputs {
        if let Ok((assets, _)) = output.contents() {
            if let Some(token) = assets.token {
                *held.entry(token.category).or_default() += i128::from(token.amount);
            }
        } else if let Some(nft) = output.nft_contents()?.1 {
            if nft.amount > 0 {
                *held.entry(nft.category).or_default() += i128::from(nft.amount);
            }
        }
    }
    Ok(held)
}

pub fn script_of(address: &str) -> Vec<u8> {
    address_to_locking_bytecode(address).unwrap()
}

/// A transaction out of nowhere: it spends a coin nobody knows.
pub fn payment(outputs: &[(Vec<u8>, i128)]) -> Transaction {
    let outputs = outputs.iter().cloned();
    payment_of(
        outputs
            .map(|(script, satoshis)| TxOutput::new(satoshis, script).unwrap())
            .collect(),
    )
}

pub fn payment_of(outputs: Vec<TxOutput>) -> Transaction {
    static PAYMENTS: AtomicU64 = AtomicU64::new(0);
    let number = PAYMENTS.fetch_add(1, Ordering::Relaxed);
    Transaction {
        version: 2,
        inputs: vec![input_of(&hex::encode(sha256(&number.to_le_bytes())), 0)],
        outputs,
        locktime: 0,
    }
}

/// Somebody spends a coin and pays it to nobody in particular.
pub fn spending(txid: &str, vout: u32) -> Transaction {
    let mut transaction = payment(&[(vec![0x6a], 0)]);
    transaction.inputs = vec![input_of(txid, vout)];
    transaction
}

fn input_of(txid: &str, vout: u32) -> TxInput {
    TxInput {
        prev_txid: hex::decode(txid).unwrap().try_into().unwrap(),
        prev_vout: vout,
        unlocking_bytecode: Vec::new(),
        sequence: SEQUENCE_FINAL,
    }
}

/// Pays everything a contract asks for: its own amount and every fee.
pub fn funding_of(contract: &Contract) -> Transaction {
    let own = script_of(&contract.contract_address);
    let mut outputs = vec![(own, contract.output_satoshis())];
    for fee in &contract.dev_fee_outputs {
        let address = fee.address.as_deref().unwrap();
        outputs.push((script_of(address), fee.satoshis.into()));
    }
    payment(&outputs)
}

// ---------------------------------------------------------------------------
// Traders

/// Somebody with one key and a wallet.
pub struct Trader {
    pub key: Key,
}

impl Trader {
    pub fn new(byte: u8) -> Trader {
        Trader {
            key: Key::from_secret(&[byte; 32]).unwrap(),
        }
    }

    pub fn public_key(&self) -> String {
        self.key.public_key_hex()
    }

    pub fn script(&self) -> Vec<u8> {
        self.key.p2pkh_locking_bytecode()
    }

    pub fn address(&self) -> String {
        p2pkh_address(NETWORK.prefix(), &hash160(&self.key.public_key))
    }

    pub fn sign(&self, digest: &[u8; 32]) -> String {
        hex::encode(self.key.sign_schnorr(digest))
    }

    /// What a wallet does with a `bch_signTransaction` request: it signs the
    /// coins of its address, and puts its signature in the first place where a
    /// contract asks for one.
    pub fn approve(&self, request: &str) -> String {
        let request: Value = serde_json::from_str(request).unwrap();
        let text = |value: &Value| value.as_str().unwrap().to_string();
        let bytes = |value: &Value| {
            let hex = text(value).replace("<Uint8Array: 0x", "").replace('>', "");
            hex::decode(hex).unwrap()
        };
        let mut transaction = Transaction::decode_hex(&text(&request["transaction"])).unwrap();
        let coins = request["sourceOutputs"].as_array().unwrap();
        let number = |value: &Value| -> i64 {
            let number = text(value).replace("<bigint: ", "").replace("n>", "");
            number.parse().unwrap()
        };
        let source = |coin: &Value| {
            let token = coin["token"].is_object().then(|| TokenAmount {
                category: hex::encode(bytes(&coin["token"]["category"])),
                amount: number(&coin["token"]["amount"]),
            });
            let satoshis = number(&coin["valueSatoshis"]);
            let assets = Assets { satoshis, token };
            TxOutput::holding(&assets, &bytes(&coin["lockingBytecode"])).unwrap()
        };
        let sources: Vec<TxOutput> = coins.iter().map(source).collect();
        for (index, coin) in coins.iter().enumerate() {
            if coin["contract"].is_object() {
                let script = bytes(&coin["contract"]["redeemScript"]);
                let digest =
                    transaction.sighash(index, &script, &sources, SIGHASH_ALL_UTXOS_FORKID);
                let mut signature = self.key.sign_schnorr(&digest.unwrap()).to_vec();
                signature.push(SIGHASH_ALL_UTXOS_FORKID);
                let unlocking = &mut transaction.inputs[index].unlocking_bytecode;
                let mut places = unlocking.windows(signature.len());
                let place = places.position(|bytes| bytes == [0; 65]).unwrap();
                unlocking[place..place + signature.len()].copy_from_slice(&signature);
            } else if sources[index].contents().unwrap().1 == self.script() {
                let signed = transaction.sign_p2pkh_input(index, &self.key, &sources);
                signed.unwrap();
            }
        }
        transaction.encode_hex()
    }

    /// The transaction of a draft after the trader's wallet signed it.
    pub fn sign_draft(&self, draft: Draft) -> String {
        self.approve(&draft.request("OPTN Hedge test").unwrap())
    }
}

pub fn sats(satoshis: i64) -> Assets {
    let token = None;
    Assets { satoshis, token }
}

/// What the writer locks for the terms above: one BCH, or 400 dollars.
pub fn option_collateral(kind: OptionKind) -> Assets {
    match kind {
        OptionKind::Call => sats(100_000_000),
        OptionKind::Put => Assets {
            satoshis: PUT_SATOSHIS,
            ..dollars(40_000)
        },
    }
}

/// Options the way the core wants to know them.
pub fn option_coins(options: &[OptionRecord]) -> Vec<OptionCoin> {
    let coins = options.iter().map(|option| OptionCoin {
        terms: option.terms.clone(),
        coin: option.coin.clone(),
    });
    coins.collect()
}

/// A server for real coins.
pub fn on_mainnet(settings: &[(&str, &str)]) -> World {
    let fees = [0x11, 0x22].map(|byte| p2pkh_address(Network::Mainnet.prefix(), &[byte; 20]));
    let mut all = vec![
        ("BCH_NETWORK", "mainnet"),
        ("OPTN_HEDGE_FEE_RECIPIENT_1", &fees[0]),
        ("OPTN_HEDGE_FEE_RECIPIENT_2", &fees[1]),
    ];
    all.extend(settings);
    World::new(&all)
}

/// So many of the dollars options are struck in, on a coin of their own.
pub fn dollars(amount: i64) -> Assets {
    let category = dollar_tokens(NETWORK)[0].category.to_string();
    Assets {
        satoshis: TOKEN_OUTPUT_SATOSHIS,
        token: Some(TokenAmount { category, amount }),
    }
}

// ---------------------------------------------------------------------------
// Prices and servers

pub fn sign_price(key: &Key, timestamp: i64, sequence: i64, price: i64) -> OraclePrice {
    let numbers = [timestamp, sequence, sequence, price];
    let message = numbers.map(|number| (number as i32).to_le_bytes()).concat();
    let signed = SignedPrice {
        signature_hex: hex::encode(key.sign_schnorr(&sha256(&message))),
        message_hex: hex::encode(message),
    };
    let message = parse_price_message(&signed.message_hex).unwrap();
    OraclePrice { signed, message }
}

/// One chain, one oracle and one clock, with a server on them.
pub struct World {
    pub app: Arc<App>,
    pub chain: Arc<FakeChain>,
    pub oracle: Key,
    pub short: Trader,
    pub long: Trader,
    pub third: Trader,
    clock: Arc<AtomicI64>,
    /// What every Chainlink node answers.
    chainlink: Arc<Mutex<Option<String>>>,
    servers: Mutex<Vec<Arc<App>>>,
    newest: Mutex<OraclePrice>,
}

impl World {
    pub fn new(settings: &[(&str, &str)]) -> World {
        World::with_store(Store::in_memory().unwrap(), settings)
    }

    pub fn with_store(store: Store, settings: &[(&str, &str)]) -> World {
        let oracle = Key::from_secret(&[7; 32]).unwrap();
        let first = sign_price(&oracle, START, 100, 40_000);
        let (chain, chainlink) = (Arc::default(), Arc::default());
        let clock = Arc::new(AtomicI64::new((START + 30) * 1_000));
        let app = server(&oracle, &chain, &clock, &chainlink, store, settings);
        let key = oracle.public_key_hex();
        app.prices.seed(&key, std::slice::from_ref(&first));
        World {
            servers: Mutex::new(vec![app.clone()]),
            newest: Mutex::new(first),
            short: Trader::new(11),
            long: Trader::new(22),
            third: Trader::new(33),
            app,
            chain,
            oracle,
            clock,
            chainlink,
        }
    }

    /// Another operator: the same chain, oracle and clock, its own database.
    pub fn another_server(&self, settings: &[(&str, &str)]) -> Arc<App> {
        let app = self.fresh_server(settings);
        let newest = self.newest.lock().unwrap().clone();
        app.prices.seed(&self.oracle.public_key_hex(), &[newest]);
        self.servers.lock().unwrap().push(app.clone());
        app
    }

    /// One that has just started: it has no price yet, and only reads those it is given.
    pub fn fresh_server(&self, settings: &[(&str, &str)]) -> Arc<App> {
        let store = Store::in_memory().unwrap();
        let (oracle, chain, clock) = (&self.oracle, &self.chain, &self.clock);
        server(oracle, chain, clock, &self.chainlink, store, settings)
    }

    pub fn now(&self) -> i64 {
        self.clock.load(Ordering::Relaxed)
    }

    pub fn set_clock(&self, now_ms: i64) {
        self.clock.store(now_ms, Ordering::Relaxed);
    }

    pub fn advance(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::Relaxed);
    }

    /// The oracle signs its next price, and every server reads it five seconds later.
    pub fn price_at(&self, timestamp: i64, price: i64) -> OraclePrice {
        let read_at = (timestamp + 5) * 1_000;
        self.clock.fetch_max(read_at, Ordering::Relaxed);
        let mut newest = self.newest.lock().unwrap();
        let sequence = newest.message.price_sequence + 1;
        *newest = sign_price(&self.oracle, timestamp, sequence, price);
        for server in self.servers.lock().unwrap().iter() {
            let key = self.oracle.public_key_hex();
            server.prices.seed(&key, std::slice::from_ref(&newest));
        }
        newest.clone()
    }

    /// One minute after the last one.
    pub fn next_price(&self, price: i64) -> OraclePrice {
        let last = self.newest.lock().unwrap().message.timestamp;
        self.price_at(last + 60, price)
    }

    /// Chainlink says a price of one BCH, which no server has read yet.
    pub fn chainlink_says(&self, usd: i64) {
        let round = crate::guard::tests::round(usd * 100_000_000, self.now() / 1_000);
        *self.chainlink.lock().unwrap() = Some(json!({"result": round}).to_string());
    }

    /// The same, and every server reads it.
    pub async fn chainlink_reports(&self, usd: i64) {
        self.chainlink_says(usd);
        let servers = self.servers.lock().unwrap().clone();
        for server in servers {
            server.refresh_reference().await;
        }
    }

    /// A new coin of a trader.
    pub fn fund(&self, trader: &Trader, satoshis: i64) -> String {
        let payment = payment(&[(trader.script(), satoshis.into())]);
        format!("{}:0", self.chain.add(payment))
    }

    /// The short trader pays a coin to the long one.
    pub fn spend(&self, outpoint: &str, satoshis: i64) -> Transaction {
        let (txid, _) = outpoint.split_once(':').unwrap();
        let mut transaction = spending(txid, 0);
        transaction.outputs = payment(&[(self.long.script(), satoshis.into())]).outputs;
        let sources = self.chain.transaction(txid).unwrap().outputs;
        let signed = transaction.sign_p2pkh_input(0, &self.short.key, &sources);
        signed.unwrap();
        transaction
    }

    /// A new coin of a trader with dollars on it.
    pub fn fund_dollars(&self, trader: &Trader, amount: i64) {
        let coin = TxOutput::holding(&dollars(amount), &trader.script()).unwrap();
        self.chain.add(payment_of(vec![coin]));
    }

    /// A hedge of the short trader that can end early at 594 dollars, and who can start that
    /// besides its writer.
    pub fn early_terms(&self, watcher: &Trader) -> OptionTerms {
        OptionTerms {
            early: Some(EarlyEnd {
                tokens: 59_400,
                watch_pubkey: Some(watcher.public_key()),
                running: 0,
            }),
            ..self.option_terms(OptionKind::Call)
        }
    }

    /// What the short trader offers in the tests: the right to buy one BCH for
    /// 600 dollars or to sell it for 400, on offer for a day.
    pub fn option_terms(&self, kind: OptionKind) -> OptionTerms {
        let now = self.now() / 1_000;
        let mut terms = OptionTerms {
            writer_pubkey: self.short.public_key(),
            premium_satoshis: 150_000,
            offer_end: now + DAY,
            expiry: now + WEEK,
            strike: match kind {
                OptionKind::Call => dollars(60_000),
                OptionKind::Put => sats(100_000_000),
            },
            fee: None,
            early: None,
        };
        // A server on mainnet does not take test dollars, and names no fee for them.
        let fee = self.app.option_fee(&terms, &option_collateral(kind));
        terms.fee = fee.unwrap_or_default();
        terms
    }

    /// The signed transaction in which the short trader offers `lots` options.
    pub fn sign_options(&self, terms: &OptionTerms, collateral: &Assets, lots: usize) -> String {
        let writer = &self.short;
        self.fund(writer, 100_000_000 * (lots as i64 + 1));
        self.fund_dollars(writer, 100_000 * lots as i64);
        let draft = build_offers(terms, collateral, lots, &[], &self.wallet(writer));
        writer.sign_draft(draft.unwrap())
    }

    pub async fn offer_options(&self, kind: OptionKind, lots: usize) -> Vec<OptionRecord> {
        let signed = self.sign_options(&self.option_terms(kind), &option_collateral(kind), lots);
        let request = SubmitOfferRequest {
            transaction_hex: Some(signed),
            txid: None,
        };
        self.app.submit_options(request).await.unwrap()
    }

    /// What the wallet of `buyer` signs to buy options, with a new coin to pay for them.
    pub fn sign_option_take(&self, buyer: &Trader, options: &[OptionRecord]) -> String {
        self.fund(buyer, 100_000_000);
        let draft = build_take(&option_coins(options), &self.wallet(buyer));
        buyer.sign_draft(draft.unwrap())
    }

    /// What the short trader offers in the tests: BCH for 400 dollars or the other
    /// way round, for a day.
    pub fn spot_terms(&self, side: SpotSide) -> SpotTerms {
        SpotTerms {
            maker_pubkey: self.short.public_key(),
            side,
            category: dollar_tokens(self.app.config.network)[0].category.into(),
            price: 40_000,
            min_satoshis: self.app.least_spot_fill().unwrap(),
            end: self.now() / 1_000 + DAY,
            fee: self.app.spot_fee().unwrap(),
        }
    }

    /// Signs a spot order for so much BCH in the place of old ones, with new coins to pay for it.
    pub fn sign_spot(&self, terms: &SpotTerms, satoshis: i64, old: &[SpotRecord]) -> String {
        let maker = &self.short;
        self.fund(maker, satoshis + 100_000_000);
        self.fund_dollars(maker, 1_000_000);
        let old: Vec<_> = old.iter().map(SpotRecord::order).collect();
        let draft = build_order(terms, satoshis, &old, &self.wallet(maker));
        maker.sign_draft(draft.unwrap())
    }

    pub async fn place_spot(&self, terms: &SpotTerms, satoshis: i64) -> SpotRecord {
        let request = SubmitOfferRequest {
            transaction_hex: Some(self.sign_spot(terms, satoshis, &[])),
            txid: None,
        };
        self.app.submit_spot(request).await.unwrap()
    }

    /// What a taker signs to fill orders, with enough of everything to do so.
    pub fn sign_spot_fill(&self, taker: &Trader, fills: &[(&SpotRecord, i64)]) -> String {
        self.fund(taker, 2_000_000_000);
        self.fund_dollars(taker, 1_000_000);
        let fills = fills.iter().map(|(order, satoshis)| SpotFill {
            order: order.order(),
            satoshis: *satoshis,
        });
        let fills: Vec<_> = fills.collect();
        let draft = build_fill(&fills, &taker.public_key(), &self.wallet(taker));
        taker.sign_draft(draft.unwrap())
    }

    /// Everything a trader has, the way a page collects it for the core.
    pub fn wallet(&self, trader: &Trader) -> Vec<WalletCoin> {
        let coins = self.chain.utxos(&trader.script()).unwrap().into_iter();
        let owned = coins.map(|coin| WalletCoin {
            public_key: trader.public_key(),
            coin: Holding {
                txid: coin.txid,
                vout: coin.vout,
                assets: Assets {
                    satoshis: coin.satoshis,
                    token: coin.token,
                },
            },
        });
        owned.collect()
    }

    pub fn contract(&self, address: &str) -> Contract {
        self.app.contract(address).unwrap()
    }

    pub fn trader(&self, side: Side) -> &Trader {
        match side {
            Side::Short => &self.short,
            Side::Long => &self.long,
        }
    }

    /// An order signed by the trader, with a new coin to show for it.
    pub fn order(&self, trader: &Trader, side: Side, lots: i64, limit: i64) -> SubmitOrderRequest {
        let coin = self.fund(trader, COIN);
        let mut order = SubmitOrderRequest {
            id: format!("order-{}", &coin[..16]),
            series_id: SERIES.into(),
            side,
            lots,
            limit_premium_bps: limit,
            trader_pubkey: trader.public_key(),
            funding_outpoints: vec![coin],
            signature: String::new(),
        };
        order.signature = trader.sign(&order_digest(&order));
        order
    }

    pub async fn place(&self, side: Side, lots: i64, limit: i64) -> SeriesOrder {
        let order = self.order(self.trader(side), side, lots, limit);
        self.app.submit_order(order).await.unwrap()
    }

    /// An on-chain offer that `trader` pays for with a new coin.
    pub fn offer_request(
        &self,
        trader: &Trader,
        side: Side,
        lots: i64,
        limit: i64,
    ) -> PrepareOfferRequest {
        PrepareOfferRequest {
            series_id: SERIES.into(),
            side,
            owner_pubkey: trader.public_key(),
            lots,
            min_fill_lots: Some(1),
            limit_premium_bps: limit,
            price_range_bps: None,
            valid_for_seconds: None,
            funding_outpoints: vec![self.fund(trader, 5 * COIN)],
            change_address: trader.address(),
        }
    }

    pub async fn post_offer(&self, trader: &Trader, request: PrepareOfferRequest) -> OnchainOffer {
        let prepared = self.app.prepare_offer(request).await.unwrap();
        let signed = trader.approve(&prepared.wallet_connect_request);
        let submit = SubmitOfferRequest {
            transaction_hex: Some(signed),
            txid: None,
        };
        self.app.submit_offer(submit).await.unwrap()
    }

    /// A side commits a new coin to the funding of a contract.
    pub async fn commit_coin(&self, address: &str, side: Side, satoshis: i64) -> Result<Contract> {
        let coin = self.fund(self.trader(side), satoshis);
        self.name_coins(address, side, vec![coin]).await
    }

    /// A side names these coins of its own for the funding of a contract.
    pub async fn name_coins(
        &self,
        address: &str,
        side: Side,
        outpoints: Vec<String>,
    ) -> Result<Contract> {
        let trader = self.trader(side);
        let change_address = trader.address();
        let digest = funding_inputs_signing_digest(address, side, &outpoints, &change_address);
        let request = FundingInputsRequest {
            side,
            outpoints,
            change_address,
            signature: trader.sign(&digest),
        };
        self.app.submit_funding_inputs(address, request).await
    }

    /// A side signs the funding transaction in its wallet.
    pub async fn sign_funding(&self, address: &str, side: Side) -> Result<Contract> {
        let session = self.contract(address).funding_session.unwrap();
        let requests = session.wallet_connect_requests.unwrap();
        let request = FundingSignatureRequest {
            side,
            signed_transaction_hex: self.trader(side).approve(requests.get(side)),
        };
        self.app.submit_funding_signature(address, request).await
    }

    /// The short side offers to hedge one BCH for a week.
    pub fn hedge_offer(&self) -> CreateOfferRequest {
        CreateOfferRequest {
            oracle_public_key: self.oracle.public_key_hex(),
            maker_side: Side::Short,
            mode: Mode::Hedge,
            maker_address: self.short.address(),
            maker_mutual_redeem_public_key: self.short.public_key(),
            collateral_bch: 1.0,
            low_liquidation_price_multiplier: 0.75,
            high_liquidation_price_multiplier: 10.0,
            duration_in_seconds: WEEK as f64,
            maker_premium_bps: None,
            expires_in_seconds: None,
        }
    }

    /// Such an offer after the long side took it.
    pub async fn new_contract(&self, duration_in_seconds: i64) -> Contract {
        let mut request = self.hedge_offer();
        request.duration_in_seconds = duration_in_seconds as f64;
        let (offer, _) = self.app.create_p2p_offer(request).unwrap();
        let taken = self
            .app
            .take_p2p_offer(&offer.offer.id, taken_by(&self.long));
        taken.await.unwrap()
    }

    /// Such a contract after somebody paid it in full.
    pub async fn funded_contract(&self, duration_in_seconds: i64) -> Contract {
        let contract = self.new_contract(duration_in_seconds).await;
        let txid = self.chain.add(funding_of(&contract));
        let address = &contract.contract_address;
        self.app.verify_funding(address, Some(&txid)).await.unwrap()
    }
}

/// What a trader signs to place an order.
pub fn order_digest(order: &SubmitOrderRequest) -> [u8; 32] {
    optn_match::order_signing_digest(&optn_match::Order {
        id: order.id.clone(),
        series_id: order.series_id.clone(),
        side: order.side,
        lots: order.lots as u64,
        limit_premium_bps: order.limit_premium_bps as i32,
        trader_pubkey: order.trader_pubkey.clone(),
        received_at_ms: 0,
        seq: 0,
        funding_outpoints: order.funding_outpoints.clone(),
        signature: String::new(),
    })
}

pub fn taken_by(trader: &Trader) -> TakeRequest {
    TakeRequest {
        taker_address: trader.address(),
        taker_mutual_redeem_public_key: trader.public_key(),
    }
}

fn server(
    oracle: &Key,
    chain: &Arc<FakeChain>,
    clock: &Arc<AtomicI64>,
    chainlink: &Arc<Mutex<Option<String>>>,
    store: Store,
    settings: &[(&str, &str)],
) -> Arc<App> {
    let fee_address = |byte| p2pkh_address(NETWORK.prefix(), &[byte; 20]);
    let config = Config::from_settings(|name| {
        if let Some((_, value)) = settings.iter().find(|(key, _)| *key == name) {
            return Some(value.to_string());
        }
        match name {
            "BCH_NETWORK" => Some(NETWORK.as_str().into()),
            "OPTN_ORACLE_PUBLIC_KEYS" => Some(oracle.public_key_hex()),
            "OPTN_ORACLE_ENDING_TIMESTAMP" => Some((START + 400 * DAY).to_string()),
            "CHAINLINK_BSC_RPC_URLS" => Some("off".into()),
            "PUBLIC_NODES" => Some("none".into()),
            "OPTN_HEDGE_FEE_RECIPIENT_1" => Some(fee_address(0x11)),
            "OPTN_HEDGE_FEE_RECIPIENT_2" => Some(fee_address(0x22)),
            _ => None,
        }
    });
    let chainlink = chainlink.clone();
    // Oracle relays answer nothing: the servers get their prices directly.
    let http = Http::Fake(Arc::new(move |url, body| {
        let answer = body.and(chainlink.lock().unwrap().clone());
        answer.ok_or_else(|| Error::new(format!("{url}: no answer")))
    }));
    let clock = clock.clone();
    let clock = Arc::new(move || clock.load(Ordering::Relaxed));
    let config = config.unwrap();
    let nodes = config.nodes().map(crate::nodes::tests::quick);
    let chain = Some(Chain::from(chain.clone()).with_nodes(nodes));
    Arc::new(App::with(config, store, chain, http, clock).unwrap())
}

/// Serves these routes on a free port of this machine.
pub async fn serve(router: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    serve_on(listener, router)
}

/// The same for a port that is known before.
pub fn serve_on(listener: TcpListener, router: Router) -> SocketAddr {
    let address = listener.local_addr().unwrap();
    let service = router.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await });
    address
}

/// An empty directory, deleted when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> TempDir {
        static DIRS: AtomicU64 = AtomicU64::new(0);
        let number = DIRS.fetch_add(1, Ordering::Relaxed);
        let name = format!("optn-server-test-{}-{number}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
