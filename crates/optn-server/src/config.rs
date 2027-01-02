// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Settings, all read from environment variables.

use crate::copies::{TermsKey, ENOUGH};
use crate::electrum::ServerAddress;
use crate::limits::{Limits, MaxConnections, TrustProxy};
use crate::nodes::{NodeAddress, Nodes};
use crate::nostr::RelayAddress;
use optn_core::address::{address_to_locking_bytecode, Network};
use optn_core::crypto::parse_public_key;
use optn_core::delphi_hedge::FeedConfig;
use optn_core::fees::{FeeConfig, ADDRESS_PLACEHOLDER};
use optn_core::tokens::{dollar_token, dollar_tokens, DollarToken};
use optn_core::{bail, Error, Result};
use std::net::IpAddr;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::time::Duration;

pub const DEFAULT_RELAY_URL: &str = "https://oracles.generalprotocols.com";
/// Public nodes of BNB Chain, each of another operator.
const DEFAULT_CHAINLINK_RPC_URLS: &str = "https://bsc-dataseed.binance.org,\
    https://bsc-rpc.publicnode.com,https://1rpc.io/bnb,https://bsc.nodereal.io,\
    https://public-bsc.nownodes.io";
/// Public servers, each of another operator.
const DEFAULT_ELECTRUM_MAINNET: &str = "fulcrum.greyh.at:50002,bch.imaginary.cash:50002,\
    bch.loping.net:50002,blackie.c3-soft.com:50002,electron.jochen-hoenicke.de:51002,\
    bch0.kister.net:50002,cashnode.bch.ninja:50002,fulcrum.criptolayer.net:50002,\
    bch.soul-dev.com:50002,fulcrum.jettscythe.xyz:50002";
const DEFAULT_ELECTRUM_CHIPNET: &str =
    "chipnet.bch.ninja:50002,chipnet.imaginary.cash:50002,chipnet.c3-soft.com:64002";
/// Names that lead to many nodes of the network, each name of another operator.
const DEFAULT_NODES_MAINNET: &str = "seed.flowee.cash:8333,\
    btccash-seeder.bitcoinunlimited.info:8333,seed.bchd.cash:8333,bchseed.c3-soft.com:8333,\
    bch.bitjson.com:8333";
const DEFAULT_NODES_CHIPNET: &str = "chipnet.bitjson.com:48333";
/// Public Nostr relays, each of another operator. They take events of the kind that the copies of
/// contract terms are, and show them to everybody, without a login.
const DEFAULT_NOSTR_RELAYS: &str = "wss://relay.primal.net,wss://nos.lol,\
    wss://nostr.bitcoiner.social,wss://nostr.hifish.org,wss://relay.nostr.net,\
    wss://nostr.data.haus";

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub docs_archive_dir: PathBuf,
    /// Set when this server also serves the web page.
    pub web_dist_dir: Option<PathBuf>,
    pub network: Network,
    /// Tried in this order: own relay, own backup relay, public relay.
    pub primary_relay_url: Option<String>,
    pub backup_relay_url: Option<String>,
    pub fallback_relay_url: Option<String>,
    /// Own BCH/USD oracle keys in priority order, and when they stop signing.
    pub own_oracle_keys: Vec<String>,
    pub own_oracle_ending: i64,
    /// The first one that is well is asked. `None` switches chain access off (development only).
    pub electrum_servers: Option<Vec<ServerAddress>>,
    /// They get a payout that no chain server takes, our own ones first.
    pub own_nodes: Vec<NodeAddress>,
    pub public_nodes: Vec<NodeAddress>,
    /// With a key the terms of open contracts are copied to these relays.
    pub terms_key: Option<TermsKey>,
    pub nostr_relays: Vec<RelayAddress>,
    /// Optional chipnet-only stand-in Delphi price token configuration.
    pub delphi_test_feed: Option<FeedConfig>,
    /// Currencies that get standard series.
    pub series_units: Vec<String>,
    /// Largest order or on-chain offer accepted, in lots. A contract with free
    /// terms may be worth as many times ten dollars.
    pub max_order_lots: i64,
    /// Whether on-chain offers can be posted and taken. Those that are open can always be cancelled.
    pub onchain_offers: bool,
    /// What new options may be in, and the first one is the usual choice. Without any there are no
    /// new options, and those that are open go on.
    pub option_dollars: Vec<&'static DollarToken>,
    /// The public key of a bot that starts the early auction of hedges made here. It can do
    /// nothing else with them.
    pub hedge_watch: Option<String>,
    /// The dollars that spot orders can be in. Empty means no new ones.
    pub spot_dollars: Vec<&'static DollarToken>,
    /// BNB Chain JSON-RPC URLs for the Chainlink start-price check; empty is off.
    pub chainlink_rpc_urls: Vec<String>,
    /// Oracle prices further than this from Chainlink start no contract.
    pub guard_max_deviation_bps: f64,
    pub fees: FeeConfig,
    pub oracle_poll: Duration,
    pub settlement_poll: Duration,
    pub offer_poll: Duration,
    pub settlement_auto_broadcast: bool,
    /// How long an unfunded contract is still looked up on chain.
    pub funding_watch_ms: i64,
    pub funding_inputs_window_ms: i64,
    pub funding_signing_window_ms: i64,
    pub mutual_close_window_ms: i64,
    /// A price move beyond this voids a contract that is not funded yet.
    pub funding_max_price_move_bps: i64,
    pub backup_dir: Option<PathBuf>,
    pub backup_interval: Duration,
    pub backups_kept: usize,
    pub trust_proxy: TrustProxy,
    pub limits: Limits,
    pub max_connections: MaxConnections,
}

/// Reads settings by name. One that is not understood stops the start.
pub struct Settings<F>(pub F);

impl<F: Fn(&str) -> Option<String>> Settings<F> {
    pub fn text(&self, name: &str) -> Option<String> {
        let value = (self.0)(name)?.trim().to_string();
        (!value.is_empty()).then_some(value)
    }

    pub fn list(&self, name: &str, default: &str) -> Vec<String> {
        let text = self.text(name).unwrap_or_else(|| default.to_string());
        text.split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect()
    }

    pub fn url(&self, name: &str) -> Option<String> {
        let url = self.text(name)?.trim_end_matches('/').to_string();
        (!url.is_empty()).then_some(url)
    }

    /// A whole number from `min`; unset gives the default.
    pub fn number(&self, name: &str, min: u32, default: u32) -> Result<u32> {
        let Some(text) = self.text(name) else {
            return Ok(default);
        };
        match text.parse() {
            Ok(value) if value >= min => Ok(value),
            _ => bail!("{name} must be a whole number of at least {min}, got \"{text}\"."),
        }
    }

    pub fn switch(&self, name: &str, default: bool) -> Result<bool> {
        match self.text(name).map(|text| text.to_lowercase()).as_deref() {
            None => Ok(default),
            Some("on") => Ok(true),
            Some("off") => Ok(false),
            Some(text) => bail!("{name} must be on or off, got \"{text}\"."),
        }
    }

    pub fn public_key(&self, name: &str) -> Result<Option<String>> {
        let Some(key) = self.text(name) else {
            return Ok(None);
        };
        if !parse_public_key(&key).is_ok_and(|bytes| hex::encode(bytes) == key) {
            bail!("{name} must be a compressed public key in lower case.");
        }
        Ok(Some(key))
    }

    pub fn port(&self, name: &str, default: u32) -> Result<u16> {
        match self.number(name, 1, default)?.try_into() {
            Ok(port) => Ok(port),
            Err(_) => bail!("{name} must be at most 65535."),
        }
    }

    pub fn millis(&self, name: &str, default: u32) -> Result<Duration> {
        Ok(Duration::from_millis(self.number(name, 1, default)?.into()))
    }

    pub fn chainlink_rpc_urls(&self) -> Vec<String> {
        match self.text("CHAINLINK_BSC_RPC_URLS") {
            Some(text) if text.eq_ignore_ascii_case("off") => Vec::new(),
            _ => self.list("CHAINLINK_BSC_RPC_URLS", DEFAULT_CHAINLINK_RPC_URLS),
        }
    }

    pub fn trust_proxy(&self) -> Result<TrustProxy> {
        TrustProxy::parse(self.text("TRUST_PROXY").as_deref())
    }

    pub fn limits(&self) -> Result<Limits> {
        Ok(Limits {
            read_per_minute: self.number("RATE_LIMIT_READ_PER_MIN", 0, 600)?,
            write_per_minute: self.number("RATE_LIMIT_WRITE_PER_MIN", 0, 60)?,
            heavy_per_minute: self.number("RATE_LIMIT_HEAVY_PER_MIN", 0, 30)?,
            exempt: exempt_addresses(&self.list("RATE_LIMIT_EXEMPT_IPS", ""))?,
        })
    }
}

impl Config {
    pub fn from_env() -> Result<Config> {
        Config::from_settings(|name| std::env::var(name).ok())
    }

    pub fn from_settings(setting: impl Fn(&str) -> Option<String>) -> Result<Config> {
        let settings = Settings(setting);
        let network = match settings.text("BCH_NETWORK").map(|n| n.to_lowercase()) {
            None => Network::Mainnet,
            Some(name) if name == "mainnet" => Network::Mainnet,
            Some(name) if name == "chipnet" => Network::Chipnet,
            Some(name) => bail!("BCH_NETWORK must be mainnet or chipnet, got \"{name}\"."),
        };
        let data_dir = PathBuf::from(settings.text("DATA_DIR").unwrap_or("./data".into()));
        let own_oracle_keys = settings.list("OPTN_ORACLE_PUBLIC_KEYS", "");
        let own_oracle_ending = settings.number("OPTN_ORACLE_ENDING_TIMESTAMP", 0, 0)?;
        if !own_oracle_keys.is_empty() && own_oracle_ending == 0 {
            bail!("OPTN_ORACLE_PUBLIC_KEYS requires OPTN_ORACLE_ENDING_TIMESTAMP.");
        }
        let fees = FeeConfig::from_settings(&settings.0);
        for index in 1..=3 {
            let name = format!("OPTN_HEDGE_FEE_RECIPIENT_{index}");
            let set = settings.text(&name).filter(|a| a != ADDRESS_PLACEHOLDER);
            if set.is_some_and(|address| address_to_locking_bytecode(&address).is_err()) {
                bail!("{name} is not a CashAddress.");
            }
        }
        let prefix = format!("{}:", network.prefix());
        if let Some(wrong) = fees
            .recipients
            .iter()
            .find(|recipient| !recipient.address.to_lowercase().starts_with(&prefix))
        {
            bail!(
                "Fee {} is not a {prefix} address, which BCH_NETWORK asks for.",
                wrong.id
            );
        }
        Ok(Config {
            host: settings.text("HOST").unwrap_or("0.0.0.0".into()),
            port: settings.port("PORT", 8080)?,
            docs_archive_dir: settings
                .text("DOCS_ARCHIVE_DIR")
                .unwrap_or("docs/archive".into())
                .into(),
            web_dist_dir: (settings.text("SERVE_WEB_DIST").as_deref() == Some("true")).then(|| {
                let dir = settings.text("WEB_DIST_DIR");
                dir.unwrap_or("web".into()).into()
            }),
            network,
            primary_relay_url: settings.url("PRIMARY_ORACLE_RELAY_URL"),
            backup_relay_url: settings.url("BACKUP_ORACLE_RELAY_URL"),
            fallback_relay_url: settings
                .url("FALLBACK_ORACLE_RELAY_URL")
                .or_else(|| settings.url("ORACLE_RELAY_URL"))
                .or(Some(DEFAULT_RELAY_URL.into())),
            own_oracle_keys,
            own_oracle_ending: own_oracle_ending.into(),
            electrum_servers: electrum_servers(&settings, network)?,
            own_nodes: nodes(&settings, "OWN_NODES", "")?,
            public_nodes: match network {
                Network::Mainnet => nodes(&settings, "PUBLIC_NODES", DEFAULT_NODES_MAINNET)?,
                Network::Chipnet => nodes(&settings, "PUBLIC_NODES", DEFAULT_NODES_CHIPNET)?,
            },
            terms_key: terms_key(&settings, network)?,
            nostr_relays: nostr_relays(&settings)?,
            delphi_test_feed: delphi_test_feed(&settings, network)?,
            series_units: settings
                .list("SERIES_UNITS", "USD")
                .iter()
                .map(|unit| unit.to_uppercase())
                .collect(),
            max_order_lots: settings
                .number("MAX_ORDER_LOTS", 1, optn_core::offer::MAX_LOTS as u32)?
                .min(optn_core::offer::MAX_LOTS as u32)
                .into(),
            // Their contract has had no outside audit, so with real coins somebody has to choose them.
            onchain_offers: settings.switch("ONCHAIN_OFFERS", network == Network::Chipnet)?,
            option_dollars: dollars(&settings, "OPTION_DOLLAR", network)?,
            hedge_watch: settings.public_key("HEDGE_WATCH_PUBKEY")?,
            spot_dollars: dollars(&settings, "SPOT_DOLLAR", network)?,
            chainlink_rpc_urls: settings.chainlink_rpc_urls(),
            guard_max_deviation_bps: settings
                .number("PRICE_GUARD_MAX_DEVIATION_BPS", 1, 200)?
                .into(),
            fees,
            oracle_poll: settings.millis("ORACLE_POLL_MS", 30_000)?,
            settlement_poll: settings.millis("SETTLEMENT_POLL_MS", 60_000)?,
            offer_poll: settings.millis("ONCHAIN_OFFER_POLL_MS", 30_000)?,
            settlement_auto_broadcast: settings.text("SETTLEMENT_AUTO_BROADCAST").as_deref()
                != Some("false"),
            funding_watch_ms: settings.number("FUNDING_WATCH_MS", 1, 86_400_000)?.into(),
            funding_inputs_window_ms: settings
                .number("FUNDING_INPUTS_WINDOW_MS", 1, 600_000)?
                .into(),
            funding_signing_window_ms: settings
                .number("FUNDING_SIGNING_WINDOW_MS", 1, 120_000)?
                .into(),
            mutual_close_window_ms: settings
                .number("MUTUAL_CLOSE_WINDOW_MS", 1, 1_800_000)?
                .into(),
            funding_max_price_move_bps: settings
                .number("FUNDING_MAX_PRICE_MOVE_BPS", 1, 100)?
                .into(),
            backup_dir: match settings.text("BACKUP_DIR") {
                Some(text) if text.eq_ignore_ascii_case("off") => None,
                Some(dir) => Some(dir.into()),
                None => Some(data_dir.join("backups")),
            },
            data_dir,
            backup_interval: settings.millis("BACKUP_INTERVAL_MS", 6 * 3_600_000)?,
            backups_kept: settings.number("BACKUP_KEEP", 1, 28)? as usize,
            trust_proxy: settings.trust_proxy()?,
            limits: settings.limits()?,
            max_connections: MaxConnections {
                per_client: settings.number("WS_MAX_PER_IP", 0, 20)? as usize,
                in_total: settings.number("WS_MAX_TOTAL", 0, 1_000)? as usize,
            },
        })
    }

    pub fn nodes(&self) -> Option<Nodes> {
        let (own, public) = (self.own_nodes.clone(), self.public_nodes.clone());
        Nodes::new(own, public, self.network)
    }
}

/// Own servers first, and public ones that stand in for them. `none` is no public server, and
/// without an own one that is no chain access; unset or empty is the list above.
fn electrum_servers<F: Fn(&str) -> Option<String>>(
    settings: &Settings<F>,
    network: Network,
) -> Result<Option<Vec<ServerAddress>>> {
    let default = match network {
        Network::Mainnet => DEFAULT_ELECTRUM_MAINNET,
        Network::Chipnet => DEFAULT_ELECTRUM_CHIPNET,
    };
    let mut names = settings.list("OWN_ELECTRUM_SERVERS", "");
    let has_public_ones = settings.text("ELECTRUM_SERVERS").as_deref() != Some("none");
    if has_public_ones {
        names.extend(settings.list("ELECTRUM_SERVERS", default));
    }
    let mut servers = Vec::new();
    for name in names {
        let server = ServerAddress::parse(&name)?;
        if !servers.contains(&server) {
            servers.push(server);
        }
    }
    if servers.is_empty() && has_public_ones {
        bail!("ELECTRUM_SERVERS names no server.");
    }
    Ok((!servers.is_empty()).then_some(servers))
}

/// `none` is no node; unset or empty is the default.
fn nodes<F: Fn(&str) -> Option<String>>(
    settings: &Settings<F>,
    name: &str,
    default: &str,
) -> Result<Vec<NodeAddress>> {
    let mut list = settings.list(name, default);
    list.retain(|node| node != "none");
    let parse = |node: String| {
        let (host, port) = node.rsplit_once(':').unwrap_or_default();
        // An IPv6 address can stand in brackets.
        let host = host.trim_start_matches('[').trim_end_matches(']');
        match port.parse::<NonZeroU16>() {
            Ok(port) if !host.is_empty() => Ok((host.to_string(), port.get())),
            _ => Err(Error::new(format!(
                "{name}: a node is written host:port, got \"{node}\"."
            ))),
        }
    };
    list.into_iter().map(parse).collect()
}

/// Without this file nothing is copied. Mainnet has no choice yet: what is on a public relay cannot
/// be taken back.
fn terms_key<F: Fn(&str) -> Option<String>>(
    settings: &Settings<F>,
    network: Network,
) -> Result<Option<TermsKey>> {
    let Some(path) = settings.text("TERMS_KEY_FILE") else {
        return Ok(None);
    };
    if network == Network::Mainnet {
        bail!(
            "TERMS_KEY_FILE: the terms of contracts are copied to public relays on chipnet only."
        );
    }
    let wrong = |reason: String| Error::new(format!("TERMS_KEY_FILE {path}: {reason}"));
    let text = std::fs::read_to_string(&path).map_err(|error| wrong(error.to_string()))?;
    let key = TermsKey::parse(&text).map_err(|error| wrong(error.to_string()))?;
    Ok(Some(key))
}

/// Test dollars on chipnet. On mainnet somebody has to choose them: the contracts have had no outside
/// audit, and a dollar token is only as good as its issuer.
fn dollars<F: Fn(&str) -> Option<String>>(
    settings: &Settings<F>,
    setting: &str,
    network: Network,
) -> Result<Vec<&'static DollarToken>> {
    let known = dollar_tokens(network);
    let names = settings.list(setting, "");
    if names.is_empty() && network == Network::Chipnet {
        return Ok(known.iter().take(1).collect());
    }
    let mut chosen = Vec::new();
    if matches!(&names[..], [name] if name.eq_ignore_ascii_case("off")) {
        return Ok(chosen);
    }
    for name in names {
        let Some(dollar) = dollar_token(network, &name) else {
            let symbols: Vec<_> = known.iter().map(|token| token.symbol).collect();
            let (symbols, network) = (symbols.join(", "), network.as_str());
            bail!("{setting} has {name}. On {network} it is off or a list out of {symbols}.");
        };
        if !chosen.contains(&dollar) {
            chosen.push(dollar);
        }
    }
    Ok(chosen)
}

fn delphi_test_feed<F: Fn(&str) -> Option<String>>(
    settings: &Settings<F>,
    network: Network,
) -> Result<Option<FeedConfig>> {
    let category = settings.text("DELPHI_TEST_FEED_CATEGORY");
    let pubkey = settings.text("DELPHI_TEST_FEED_PUBKEY");
    let (category, pubkey) = match (category, pubkey) {
        (None, None) => return Ok(None),
        (Some(c), Some(p)) => (c, p),
        _ => bail!("DELPHI_TEST_FEED_CATEGORY and DELPHI_TEST_FEED_PUBKEY must be set together."),
    };
    if network != Network::Chipnet {
        bail!("Experimental Delphi contracts are on chipnet only.");
    }
    Ok(Some(FeedConfig::new(&category, &pubkey)?))
}

fn nostr_relays<F: Fn(&str) -> Option<String>>(
    settings: &Settings<F>,
) -> Result<Vec<RelayAddress>> {
    let mut relays: Vec<RelayAddress> = Vec::new();
    for name in settings.list("NOSTR_RELAYS", DEFAULT_NOSTR_RELAYS) {
        let relay = RelayAddress::parse(&name)?;
        // Two paths at one door lead to the same operator.
        let is_same = |other: &RelayAddress| (&other.host, other.port) == (&relay.host, relay.port);
        if !relays.iter().any(is_same) {
            relays.push(relay);
        }
    }
    if relays.len() < ENOUGH {
        bail!("NOSTR_RELAYS has to name at least {ENOUGH} relays.");
    }
    Ok(relays)
}

fn exempt_addresses(list: &[String]) -> Result<Vec<IpAddr>> {
    let mut out = Vec::new();
    for text in list {
        match text.parse::<IpAddr>() {
            Ok(ip) => out.push(ip.to_canonical()),
            Err(_) => bail!("RATE_LIMIT_EXEMPT_IPS: \"{text}\" is not an IP address."),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use optn_core::address::p2pkh_address;
    use std::collections::BTreeSet;

    fn config(settings: &[(&str, &str)]) -> Result<Config> {
        Config::from_settings(|name| {
            let found = settings.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn defaults_run_on_mainnet_with_every_check_on() {
        let config = config(&[]).unwrap();
        assert_eq!((config.port, config.network), (8080, Network::Mainnet));
        assert_eq!(config.electrum_servers.unwrap().len(), 10);
        assert_eq!(config.chainlink_rpc_urls.len(), 5);
        assert_eq!(config.backup_dir, Some("./data/backups".into()));
        assert_eq!(config.max_order_lots, 100_000);
        assert!(config.settlement_auto_broadcast);
        assert!(config.web_dist_dir.is_none());
        assert!(config.fees.recipients.is_empty());
    }

    /// The sites run in closed networks. What their gate does not name cannot be reached, and nothing
    /// but an error in the health route would say so.
    #[test]
    fn the_gates_let_every_default_server_and_node_through() {
        let of_site = |network, gate: &'static str, compose: &'static str| {
            let config = config(&[("BCH_NETWORK", network)]).unwrap();
            let servers = config.electrum_servers.unwrap().into_iter();
            let mut wanted: Vec<_> = servers.map(|server| (server.host, server.port)).collect();
            let relay = config.fallback_relay_url.unwrap();
            for url in config.chainlink_rpc_urls.iter().chain([&relay]) {
                wanted.push((crate::http::host(url).to_string(), 443));
            }
            for relay in config.nostr_relays {
                match config.network {
                    Network::Chipnet => wanted.push((relay.host, relay.port)),
                    // Nothing is copied from there, so there is nobody to let through.
                    Network::Mainnet => assert!(!gate.contains(&relay.host)),
                }
            }
            for (host, port) in wanted {
                let is_named = |line: &str| {
                    let mut words = line.split_whitespace();
                    words.next() == Some(&format!("{host}:{port}"))
                        && words.next() == Some(&format!("{host}:{port};"))
                };
                assert!(gate.lines().any(is_named), "{network} gate: {host}:{port}");
                let alias = format!("- {host}");
                let is_there = compose.lines().any(|line| line.trim() == alias);
                assert!(is_there, "{network} aliases: {host}");
            }
            // The gate looks for the nodes, because all that is open in there are its own ports.
            let setting = |line: &'static str| line.trim().strip_prefix("PUBLIC_NODES: ");
            let ports = compose.lines().find_map(setting).unwrap();
            let ports = self::config(&[("PUBLIC_NODES", ports.trim_matches('"'))]).unwrap();
            let ports: Vec<u16> = ports.public_nodes.iter().map(|(_, port)| *port).collect();
            let (first, last) = (ports[0], ports[ports.len() - 1]);
            assert_eq!(ports, (first..=last).collect::<Vec<_>>());
            assert!(gate.contains(&format!("listen {first}-{last};")));
            assert!(compose.lines().any(|line| line.trim() == "- nodes"));
            let behind = |port: &u16| {
                let is_it = |word: &str| word == "default" || word == port.to_string();
                let mut lines = gate.lines().map(str::split_whitespace);
                lines
                    .find_map(|mut words| words.next().filter(|word| is_it(word)).and(words.next()))
            };
            let behind: BTreeSet<_> = ports.iter().filter_map(behind).collect();
            let names = config.public_nodes.iter();
            let names: Vec<_> = names
                .map(|(host, port)| format!("{host}:{port};"))
                .collect();
            assert_eq!(behind, names.iter().map(String::as_str).collect());
        };
        of_site(
            "mainnet",
            include_str!("../../../deploy/mainnet/gate.conf"),
            include_str!("../../../deploy/mainnet/compose.yml"),
        );
        of_site(
            "chipnet",
            include_str!("../../../deploy/chipnet-demo/gate.conf"),
            include_str!("../../../deploy/chipnet-demo/compose.yml"),
        );
    }

    fn yaml_service<'a>(text: &'a str, name: &str) -> &'a str {
        let header = format!("\n  {name}:\n");
        let start = text
            .find(&header)
            .unwrap_or_else(|| panic!("no service {name}"))
            + 1;
        let rest = &text[start..];
        let end = rest
            .match_indices("\n  ")
            .find(|(at, _)| {
                rest[at + 3..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic())
            })
            .map(|(at, _)| at)
            .unwrap_or(rest.len());
        &rest[..end]
    }

    #[test]
    fn chipnet_sites_can_read_the_delphi_feed_and_mainnet_compose_does_not() {
        let demo = include_str!("../../../deploy/chipnet-demo/compose.yml");
        let lan = include_str!("../../../docker-compose.yml");
        let mainnet = include_str!("../../../deploy/mainnet/compose.yml");
        let mainnet_update = include_str!("../../../deploy/mainnet/update.sh");
        let demo_server = yaml_service(demo, "server");
        let demo_feed = yaml_service(demo, "delphi-feed");
        let lan_server = yaml_service(lan, "server");
        for text in [demo_server, lan_server] {
            assert!(text.contains("DELPHI_TEST_FEED_CATEGORY"));
            assert!(text.contains("DELPHI_TEST_FEED_PUBKEY"));
            assert!(!text.contains("DELPHI_FEED_WIF_FILE"));
            assert!(!text.contains("delphi_feed"));
        }
        assert!(demo_feed.contains("optn-server\", \"delphi-feed\""));
        assert!(demo_feed.contains("profiles: [\"delphi\"]"));
        assert!(demo_feed.contains("DELPHI_FEED_WIF_FILE"));
        assert!(demo_feed.contains("DELPHI_FEED_FEE_WORD"));
        assert!(demo.contains("delphi_feed:"));
        let update = include_str!("../../../deploy/chipnet-demo/update.sh");
        assert!(update.contains("--profile delphi"));
        assert!(update.contains("profiles: \\[\"delphi\"\\]"));
        assert!(update.contains("demo_setting"));
        assert!(update.contains("feed_is_fresh"));
        assert!(update.contains("rm -sf delphi-feed"));
        assert!(!mainnet.contains("DELPHI_"));
        assert!(!mainnet.contains("delphi-feed"));
        assert!(!mainnet_update.contains("DELPHI_"));
        assert!(!mainnet_update.contains("delphi-feed"));
    }

    #[test]
    fn chipnet_update_reads_compose_env_and_accepts_only_a_fresh_feed() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let script = root.join("deploy/chipnet-demo/test-update-settings.sh");
        let output = std::process::Command::new("bash")
            .arg(&script)
            .current_dir(&root)
            .output()
            .expect("bash");
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn onchain_offers_have_to_be_chosen_on_mainnet() {
        let chipnet = ("BCH_NETWORK", "chipnet");
        for (settings, expected) in [
            (vec![], false),
            (vec![("ONCHAIN_OFFERS", "")], false),
            (vec![("ONCHAIN_OFFERS", "On")], true),
            (vec![chipnet], true),
            (vec![chipnet, ("ONCHAIN_OFFERS", "off")], false),
        ] {
            let found = config(&settings).unwrap().onchain_offers;
            assert_eq!(found, expected, "{settings:?}");
        }
    }

    #[test]
    fn the_dollars_have_to_be_chosen_on_mainnet() {
        let chipnet = ("BCH_NETWORK", "chipnet");
        let dollar = |text| ("OPTION_DOLLAR", text);
        for (settings, expected) in [
            (vec![], ""),
            (vec![dollar("")], ""),
            (vec![dollar("PUSD")], "PUSD"),
            (vec![dollar("musd")], "MUSD"),
            (vec![dollar("PUSD,MUSD")], "PUSD MUSD"),
            // The first one is the usual choice. To name one twice changes nothing.
            (vec![dollar(" musd , PUSD, MUSD,")], "MUSD PUSD"),
            (vec![dollar("off")], ""),
            (vec![chipnet], "TEST-USD"),
            (vec![chipnet, dollar("")], "TEST-USD"),
            (vec![chipnet, dollar("Off")], ""),
        ] {
            let found = config(&settings).unwrap().option_dollars;
            let symbols: Vec<_> = found.iter().map(|token| token.symbol).collect();
            assert_eq!(symbols.join(" "), expected, "{settings:?}");
        }
        // Somebody who starts early auctions, named by their public key.
        let key = "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
        let watch = |key| config(&[("HEDGE_WATCH_PUBKEY", key)]).map(|config| config.hedge_watch);
        assert_eq!(watch(""), Ok(None));
        assert_eq!(watch(key), Ok(Some(key.into())));
        for wrong in [&key[2..], &key.to_uppercase(), "02"] {
            assert!(watch(wrong).is_err(), "{wrong}");
        }
        // Options and spot orders are chosen apart from each other.
        let apart = [dollar("MUSD"), ("SPOT_DOLLAR", "PUSD")];
        let found = config(&apart).unwrap();
        let symbol = |dollars: &[&DollarToken]| dollars[0].symbol;
        assert_eq!(symbol(&found.option_dollars), "MUSD");
        assert_eq!(symbol(&found.spot_dollars), "PUSD");
        assert!(config(&[dollar("MUSD")]).unwrap().spot_dollars.is_empty());
        let refused = config(&[("SPOT_DOLLAR", "USDT")]).unwrap_err();
        assert!(refused.to_string().starts_with("SPOT_DOLLAR has USDT."));
        // The dollar of one network is worth nothing on the other.
        for (settings, wrong, known) in [
            (vec![dollar("TEST-USD")], "TEST-USD", "PUSD, MUSD"),
            (vec![dollar("PUSD,USDT")], "USDT", "PUSD, MUSD"),
            (vec![dollar("off,PUSD")], "off", "PUSD, MUSD"),
            (vec![chipnet, dollar("PUSD")], "PUSD", "TEST-USD"),
        ] {
            let refused = config(&settings).unwrap_err().to_string();
            let is_clear = refused.contains(&format!("has {wrong}."))
                && refused.contains(&format!("out of {known}."));
            assert!(is_clear, "{refused}");
        }
    }

    #[test]
    fn a_setting_that_is_not_understood_stops_the_start() {
        for wrong in [
            ("PORT", "0"),
            ("PORT", "65536"),
            ("BCH_NETWORK", "testnet"),
            ("ORACLE_POLL_MS", "30s"),
            ("ELECTRUM_SERVERS", "host"),
            ("ELECTRUM_SERVERS", ","),
            ("OWN_ELECTRUM_SERVERS", "none"),
            ("OWN_NODES", "host"),
            ("OWN_NODES", ":8333"),
            ("PUBLIC_NODES", "host:0"),
            ("PUBLIC_NODES", "a:1,host:65536"),
            ("NOSTR_RELAYS", "wss://a,wss://b"),
            ("NOSTR_RELAYS", "wss://a,wss://b,wss://b"),
            ("NOSTR_RELAYS", "wss://a,wss://b,wss://B:443"),
            ("NOSTR_RELAYS", "wss://a,wss://b,wss://b/path"),
            ("NOSTR_RELAYS", "wss://a,wss://b,https://c"),
            ("MAX_ORDER_LOTS", "0"),
            ("ONCHAIN_OFFERS", "true"),
            ("OPTN_ORACLE_PUBLIC_KEYS", "02aa"),
            ("RATE_LIMIT_EXEMPT_IPS", "bot"),
            ("TRUST_PROXY", "10.0.0.0/33"),
            ("TRUST_PROXY", "10.0.0.1/255"),
            ("OPTN_HEDGE_FEE_RECIPIENT_2", "bitcoincash:qtypo"),
        ] {
            assert!(config(&[wrong]).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn terms_are_copied_only_with_a_key_and_only_on_chipnet() {
        let dir = TempDir::new();
        let file = |text: &str| {
            let path = dir.path().join(text.len().to_string());
            std::fs::write(&path, text).unwrap();
            path.to_str().unwrap().to_string()
        };
        let with = |network, path: &str| {
            let settings = [("BCH_NETWORK", network), ("TERMS_KEY_FILE", path)];
            config(&settings).map(|config| config.terms_key.is_some())
        };
        let key = file(&(hex::encode([7; 32]) + "\n"));
        assert_eq!(with("chipnet", &key), Ok(true));
        assert_eq!(with("chipnet", ""), Ok(false));
        assert_eq!(with("mainnet", ""), Ok(false));
        let refusal = |network, path: &str| with(network, path).unwrap_err().to_string();
        assert!(refusal("mainnet", &key).contains("on chipnet only"));
        for text in ["", "07", &"07".repeat(33), &"zz".repeat(32)] {
            let refusal = refusal("chipnet", &file(text));
            assert!(refusal.contains("64 hex characters"), "{refusal}");
        }
        assert!(refusal("chipnet", "/no/such/file").contains("/no/such/file"));
        assert_eq!(config(&[]).unwrap().nostr_relays.len(), 6);
    }

    #[test]
    fn delphi_test_feed_is_chipnet_only_and_needs_both_fields() {
        let cat = "11".repeat(32);
        let pubkey = optn_core::crypto::Key::from_secret(&[7u8; 32])
            .unwrap()
            .public_key_hex();
        assert!(config(&[]).unwrap().delphi_test_feed.is_none());
        let ok = config(&[
            ("BCH_NETWORK", "chipnet"),
            ("DELPHI_TEST_FEED_CATEGORY", &cat),
            ("DELPHI_TEST_FEED_PUBKEY", &pubkey),
        ])
        .unwrap();
        assert!(ok.delphi_test_feed.is_some());
        let mainnet = config(&[
            ("BCH_NETWORK", "mainnet"),
            ("DELPHI_TEST_FEED_CATEGORY", &cat),
            ("DELPHI_TEST_FEED_PUBKEY", &pubkey),
        ])
        .unwrap_err()
        .to_string();
        assert!(mainnet.contains("chipnet only"), "{mainnet}");
        assert!(config(&[
            ("BCH_NETWORK", "chipnet"),
            ("DELPHI_TEST_FEED_CATEGORY", &cat),
        ])
        .is_err());
        assert!(config(&[
            ("BCH_NETWORK", "chipnet"),
            ("DELPHI_TEST_FEED_CATEGORY", "bad"),
            ("DELPHI_TEST_FEED_PUBKEY", &pubkey),
        ])
        .is_err());
    }

    #[test]
    fn fee_addresses_must_be_of_the_network() {
        let recipient = |network, address: &str| {
            config(&[
                ("BCH_NETWORK", network),
                ("OPTN_HEDGE_FEE_RECIPIENT_1", address),
            ])
        };
        let address = |network: Network| p2pkh_address(network.prefix(), &[7; 20]);
        let (mainnet, chipnet) = (address(Network::Mainnet), address(Network::Chipnet));
        let fees = |network, address| recipient(network, address).unwrap().fees.recipients;
        assert_eq!(fees("mainnet", &mainnet).len(), 1);
        assert_eq!(fees("chipnet", &chipnet).len(), 1);
        assert_eq!(fees("mainnet", ADDRESS_PLACEHOLDER).len(), 0);
        assert!(recipient("mainnet", &chipnet).is_err());
        assert!(recipient("chipnet", &mainnet).is_err());
    }

    #[test]
    fn off_and_none_switch_features_off() {
        let config = config(&[
            ("ELECTRUM_SERVERS", "none"),
            ("CHAINLINK_BSC_RPC_URLS", "off"),
            ("BACKUP_DIR", "off"),
            ("SETTLEMENT_AUTO_BROADCAST", "false"),
            ("RATE_LIMIT_READ_PER_MIN", "0"),
        ])
        .unwrap();
        assert!(config.electrum_servers.is_none());
        assert!(config.chainlink_rpc_urls.is_empty());
        assert!(config.backup_dir.is_none());
        assert!(!config.settlement_auto_broadcast);
        assert_eq!(config.limits.read_per_minute, 0);
    }

    #[test]
    fn an_empty_server_list_means_the_public_servers() {
        let servers = |network| {
            config(&[("BCH_NETWORK", network), ("ELECTRUM_SERVERS", "")])
                .unwrap()
                .electrum_servers
                .unwrap()
        };
        assert_eq!(servers("chipnet")[0].host, "chipnet.bch.ninja");
        assert_eq!(servers("mainnet")[0].host, "fulcrum.greyh.at");
    }

    #[test]
    fn own_servers_come_first_and_can_be_the_only_ones() {
        let servers = |own, public| {
            let settings = [("OWN_ELECTRUM_SERVERS", own), ("ELECTRUM_SERVERS", public)];
            let servers = config(&settings).unwrap().electrum_servers;
            servers.map(|servers| servers.iter().map(ToString::to_string).collect::<Vec<_>>())
        };
        let of = |names: &[&str]| Some(names.iter().map(ToString::to_string).collect());
        assert_eq!(servers("a:1, b:2", "c:3"), of(&["a:1", "b:2", "c:3"]));
        assert_eq!(servers("a:1", "").unwrap().len(), 11);
        // One that is in both lists is asked once.
        assert_eq!(servers("a:1", "b:2,a:1"), of(&["a:1", "b:2"]));
        assert_eq!(servers("a:1", "none"), of(&["a:1"]));
        assert_eq!(servers("", "none"), None);
    }

    #[test]
    fn nodes_can_be_our_own_and_public_ones() {
        let nodes = |settings: &[(&str, &str)]| {
            let config = config(settings).unwrap();
            (config.own_nodes, config.public_nodes)
        };
        let of = |host: &str, port| (host.to_string(), port);
        let (own, public) = nodes(&[]);
        assert_eq!((own.len(), public.len()), (0, 5));
        assert!(public.iter().all(|(_, port)| *port == 8_333));
        let chipnet = [("BCH_NETWORK", "chipnet"), ("OWN_NODES", "a:1, 10.0.0.2:2")];
        let own = vec![of("a", 1), of("10.0.0.2", 2)];
        assert_eq!(
            nodes(&chipnet),
            (own, vec![of("chipnet.bitjson.com", 48_333)])
        );
        for address in ["[::1]:3", "::1:3"] {
            assert_eq!(nodes(&[("OWN_NODES", address)]).0, [of("::1", 3)]);
        }
        assert_eq!(nodes(&[("PUBLIC_NODES", "")]).1.len(), 5);
        assert_eq!(nodes(&[("PUBLIC_NODES", "none")]), (vec![], vec![]));
        assert!(config(&[("PUBLIC_NODES", "none")])
            .unwrap()
            .nodes()
            .is_none());
        assert!(config(&[]).unwrap().nodes().is_some());
    }
}
