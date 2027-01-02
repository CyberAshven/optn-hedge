// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Who a request comes from, and how many it may make.

use optn_core::{Error, Result};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Mutex;

/// Which hops of `X-Forwarded-For` are believed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustProxy {
    All,
    /// This many proxies stand in front of the server.
    Hops(usize),
    /// Proxies in these networks.
    Networks(Vec<(IpAddr, u8)>),
}

const PRIVATE_NETWORKS: &str = "loopback, linklocal, uniquelocal";

impl TrustProxy {
    /// `true`, `false`, a number of proxies, or a list of networks and
    /// `loopback`, `linklocal`, `uniquelocal`. Unset trusts the private networks.
    pub fn parse(value: Option<&str>) -> Result<TrustProxy> {
        let text = value.unwrap_or(PRIVATE_NETWORKS);
        match text {
            "true" => return Ok(TrustProxy::All),
            "false" => return Ok(TrustProxy::Hops(0)),
            _ => {}
        }
        if let Ok(hops) = text.parse() {
            return Ok(TrustProxy::Hops(hops));
        }
        let mut networks = Vec::new();
        for name in text.split(',').map(str::trim) {
            let members: &[&str] = match name {
                "loopback" => &["127.0.0.0/8", "::1"],
                "linklocal" => &["169.254.0.0/16", "fe80::/10"],
                "uniquelocal" => &["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7"],
                other => &[other],
            };
            for network in members {
                networks.push(parse_network(network)?);
            }
        }
        Ok(TrustProxy::Networks(networks))
    }

    fn trusts(&self, address: IpAddr, hop: usize) -> bool {
        match self {
            TrustProxy::All => true,
            TrustProxy::Hops(hops) => hop < *hops,
            TrustProxy::Networks(networks) => {
                networks.iter().any(|network| contains(network, address))
            }
        }
    }

    /// The first address, counted from this server outwards, that is no trusted
    /// proxy. `forwarded_for` is the header as received.
    pub fn client(&self, socket: IpAddr, forwarded_for: &str) -> IpAddr {
        let mut client = socket.to_canonical();
        for (hop, text) in forwarded_for.split(',').rev().enumerate() {
            let Ok(next) = text.trim().parse::<IpAddr>() else {
                break;
            };
            if !self.trusts(client, hop) {
                break;
            }
            client = next.to_canonical();
        }
        client
    }
}

fn parse_network(text: &str) -> Result<(IpAddr, u8)> {
    let (address, bits) = match text.split_once('/') {
        Some((address, bits)) => (address, Some(bits)),
        None => (text, None),
    };
    let network = || {
        let address = address.parse::<IpAddr>().ok()?.to_canonical();
        let width = if address.is_ipv4() { 32 } else { 128 };
        let bits = bits.map_or(Some(width), |bits| bits.parse().ok())?;
        (bits <= width).then_some((address, bits))
    };
    network().ok_or_else(|| Error::new(format!("TRUST_PROXY: \"{text}\" is not a network.")))
}

fn contains((network, bits): &(IpAddr, u8), address: IpAddr) -> bool {
    let same = |a: u128, b: u128, width: u32| {
        let drop = width - u32::from(*bits);
        drop >= 128 || a >> drop == b >> drop
    };
    match (network, address) {
        (IpAddr::V4(a), IpAddr::V4(b)) => same(a.to_bits().into(), b.to_bits().into(), 32),
        (IpAddr::V6(a), IpAddr::V6(b)) => same(a.to_bits(), b.to_bits(), 128),
        _ => false,
    }
}

/// Whom a request is counted against. One connection to the internet usually
/// comes with 2^64 IPv6 addresses, so those count as one.
fn counted_as(client: IpAddr) -> IpAddr {
    match client {
        IpAddr::V6(address) => {
            let network = address.to_bits() & !u128::from(u64::MAX);
            Ipv6Addr::from_bits(network).into()
        }
        client => client,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestClass {
    Read,
    Write,
    /// Looks at the chain or runs a simulation.
    Heavy,
}

/// `None` for paths that are not limited.
pub fn classify(method: &str, path: &str) -> Option<RequestClass> {
    let route = path.strip_prefix("/api/")?;
    if matches!(route, "v1/chain/tip" | "v1/delphi/feed") {
        return Some(RequestClass::Heavy);
    }
    if method == "POST" {
        let heavy = match route.strip_prefix("v1/") {
            Some("chain/utxos" | "chain/transactions" | "simulate") => true,
            Some("test-dollars" | "test-coins/pay") => true,
            Some("options" | "options/submit") => true,
            Some("spot" | "spot/submit") => true,
            Some("delphi/contracts") => true,
            Some("onchain-offers" | "onchain-offers/prepare") => true,
            Some(route) => {
                route.starts_with("delphi/contracts/")
                    || route
                        .strip_prefix("onchain-offers/")
                        .and_then(|rest| rest.split_once('/'))
                        .is_some_and(|(_, action)| matches!(action, "take" | "submit"))
            }
            None => false,
        };
        if heavy {
            return Some(RequestClass::Heavy);
        }
    }
    Some(match method {
        "GET" | "HEAD" | "OPTIONS" => RequestClass::Read,
        _ => RequestClass::Write,
    })
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub read_per_minute: u32,
    pub write_per_minute: u32,
    pub heavy_per_minute: u32,
    /// Never limited, a market maker on the same host for example.
    pub exempt: Vec<IpAddr>,
}

/// How many WebSocket connections may be open at once. 0 is no limit.
#[derive(Debug, Clone, Copy, Default)]
pub struct MaxConnections {
    pub per_client: usize,
    pub in_total: usize,
}

struct Bucket {
    tokens: f64,
    updated_ms: i64,
}

/// Token buckets: a full minute's requests at once, refilled continuously.
struct Buckets {
    per_minute: f64,
    by_client: HashMap<IpAddr, Bucket>,
}

const MAX_CLIENTS: usize = 100_000;

impl Buckets {
    fn new(per_minute: u32) -> Buckets {
        Buckets {
            per_minute: per_minute.into(),
            by_client: HashMap::new(),
        }
    }

    fn refilled(&self, bucket: &Bucket, now_ms: i64) -> f64 {
        let added = (now_ms - bucket.updated_ms).max(0) as f64 * self.per_minute / 60_000.0;
        (bucket.tokens + added).min(self.per_minute)
    }

    /// Takes one token, or says how many milliseconds until there is one.
    fn take(&mut self, client: IpAddr, now_ms: i64) -> std::result::Result<(), i64> {
        if self.per_minute == 0.0 {
            return Ok(());
        }
        let tokens = match self.by_client.get(&client) {
            Some(bucket) => self.refilled(bucket, now_ms),
            None => {
                if self.by_client.len() >= MAX_CLIENTS {
                    self.make_room(now_ms);
                }
                self.per_minute
            }
        };
        let allowed = tokens >= 1.0;
        let bucket = Bucket {
            tokens: if allowed { tokens - 1.0 } else { tokens },
            updated_ms: now_ms,
        };
        self.by_client.insert(client, bucket);
        if allowed {
            return Ok(());
        }
        Err(((1.0 - tokens) * 60_000.0 / self.per_minute).ceil() as i64)
    }

    /// Full buckets carry no information.
    fn forget_idle(&mut self, now_ms: i64) {
        let mut buckets = std::mem::take(&mut self.by_client);
        buckets.retain(|_, bucket| self.refilled(bucket, now_ms) < self.per_minute);
        self.by_client = buckets;
    }

    fn make_room(&mut self, now_ms: i64) {
        self.forget_idle(now_ms);
        if self.by_client.len() < MAX_CLIENTS {
            return;
        }
        let oldest = self.by_client.iter().min_by_key(|(_, b)| b.updated_ms);
        if let Some(client) = oldest.map(|(client, _)| *client) {
            self.by_client.remove(&client);
        }
    }
}

pub struct RateLimiter {
    exempt: Vec<IpAddr>,
    read: Mutex<Buckets>,
    write: Mutex<Buckets>,
    heavy: Mutex<Buckets>,
    /// Open WebSocket connections per client.
    connections: Mutex<HashMap<IpAddr, usize>>,
    max_connections: MaxConnections,
}

impl RateLimiter {
    pub fn new(limits: &Limits, max_connections: MaxConnections) -> RateLimiter {
        RateLimiter {
            exempt: limits.exempt.clone(),
            read: Mutex::new(Buckets::new(limits.read_per_minute)),
            write: Mutex::new(Buckets::new(limits.write_per_minute)),
            heavy: Mutex::new(Buckets::new(limits.heavy_per_minute)),
            connections: Mutex::default(),
            max_connections,
        }
    }

    /// `Err` holds the seconds to wait.
    pub fn take(
        &self,
        class: RequestClass,
        client: IpAddr,
        now_ms: i64,
    ) -> std::result::Result<(), i64> {
        if self.exempt.contains(&client) {
            return Ok(());
        }
        let buckets = match class {
            RequestClass::Read => &self.read,
            RequestClass::Write => &self.write,
            RequestClass::Heavy => &self.heavy,
        };
        let taken = buckets.lock().unwrap().take(counted_as(client), now_ms);
        taken.map_err(|wait_ms| (wait_ms + 999).div_euclid(1_000).max(1))
    }

    pub fn forget_idle(&self, now_ms: i64) {
        for buckets in [&self.read, &self.write, &self.heavy] {
            buckets.lock().unwrap().forget_idle(now_ms);
        }
    }

    pub fn open_connection(&self, client: IpAddr) -> bool {
        let network = counted_as(client);
        let mut connections = self.connections.lock().unwrap();
        let open = connections.get(&network).copied().unwrap_or(0);
        let is_full = |open, max| max > 0 && open >= max;
        let refused = is_full(open, self.max_connections.per_client)
            || is_full(connections.values().sum(), self.max_connections.in_total);
        if refused && !self.exempt.contains(&client) {
            return false;
        }
        connections.insert(network, open + 1);
        true
    }

    pub fn close_connection(&self, client: IpAddr) {
        let client = counted_as(client);
        let mut connections = self.connections.lock().unwrap();
        if let Some(count) = connections.get_mut(&client) {
            *count -= 1;
            if *count == 0 {
                connections.remove(&client);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn one_connection_each() -> MaxConnections {
        MaxConnections {
            per_client: 1,
            in_total: 0,
        }
    }

    #[test]
    fn requests_fall_into_three_classes() {
        use RequestClass::*;
        for (method, path, class) in [
            ("GET", "/", None),
            ("GET", "/docs/archive/a.pdf", None),
            ("GET", "/api/v1/health", Some(Read)),
            ("GET", "/api/v1/onchain-offers", Some(Read)),
            ("POST", "/api/v1/onchain-offers", Some(Heavy)),
            ("POST", "/api/v1/onchain-offers/prepare", Some(Heavy)),
            ("POST", "/api/v1/onchain-offers/ab:0/take", Some(Heavy)),
            ("POST", "/api/v1/onchain-offers/ab:0/submit", Some(Heavy)),
            ("POST", "/api/v1/onchain-offers/ab:0/cancel", Some(Write)),
            ("GET", "/api/v1/options/ab:0", Some(Read)),
            ("POST", "/api/v1/options", Some(Heavy)),
            ("POST", "/api/v1/options/submit", Some(Heavy)),
            ("GET", "/api/v1/spot", Some(Read)),
            ("POST", "/api/v1/spot", Some(Heavy)),
            ("POST", "/api/v1/spot/submit", Some(Heavy)),
            ("GET", "/api/v1/delphi/feed", Some(Heavy)),
            ("GET", "/api/v1/delphi/contracts", Some(Read)),
            ("POST", "/api/v1/delphi/contracts", Some(Heavy)),
            (
                "POST",
                "/api/v1/delphi/contracts/bchtest:p/fund",
                Some(Heavy),
            ),
            (
                "POST",
                "/api/v1/delphi/contracts/bchtest:p/settle",
                Some(Heavy),
            ),
            ("GET", "/api/v1/chain/tip", Some(Heavy)),
            ("POST", "/api/v1/test-dollars", Some(Heavy)),
            ("POST", "/api/v1/test-coins", Some(Write)),
            ("POST", "/api/v1/test-coins/pay", Some(Heavy)),
            ("POST", "/api/v1/chain/utxos", Some(Heavy)),
            ("POST", "/api/v1/chain/transactions", Some(Heavy)),
            ("POST", "/api/v1/simulate", Some(Heavy)),
            ("POST", "/api/v1/orders", Some(Write)),
            ("DELETE", "/api/v1/orders/x", Some(Write)),
        ] {
            assert_eq!(classify(method, path), class, "{method} {path}");
        }
    }

    #[test]
    fn a_bucket_allows_a_burst_and_then_refills() {
        let mut buckets = Buckets::new(3);
        let client = ip("1.2.3.4");
        for _ in 0..3 {
            assert_eq!(buckets.take(client, 0), Ok(()));
        }
        assert_eq!(buckets.take(client, 0), Err(20_000));
        assert_eq!(buckets.take(client, 19_999), Err(1));
        assert_eq!(buckets.take(client, 20_000), Ok(()));
        assert_eq!(buckets.take(ip("1.2.3.5"), 0), Ok(()));
        buckets.forget_idle(79_999);
        assert_eq!(buckets.by_client.len(), 1);
        buckets.forget_idle(80_000);
        assert_eq!(buckets.by_client.len(), 0);
    }

    #[test]
    fn exempt_clients_and_a_limit_of_zero_are_never_refused() {
        let limits = Limits {
            read_per_minute: 0,
            write_per_minute: 1,
            heavy_per_minute: 1,
            exempt: vec![ip("10.0.0.9")],
        };
        let limiter = RateLimiter::new(&limits, one_connection_each());
        let (bot, other) = (ip("10.0.0.9"), ip("10.0.0.8"));
        for _ in 0..5 {
            assert_eq!(limiter.take(RequestClass::Read, other, 0), Ok(()));
            assert_eq!(limiter.take(RequestClass::Write, bot, 0), Ok(()));
            assert!(limiter.open_connection(bot));
        }
        assert_eq!(limiter.take(RequestClass::Write, other, 0), Ok(()));
        assert_eq!(limiter.take(RequestClass::Write, other, 0), Err(60));
        assert!(limiter.open_connection(other));
        assert!(!limiter.open_connection(other));
        limiter.close_connection(other);
        assert!(limiter.open_connection(other));
    }

    #[test]
    fn the_addresses_of_one_ipv6_network_share_a_budget() {
        let limits = Limits {
            read_per_minute: 1,
            write_per_minute: 1,
            heavy_per_minute: 1,
            exempt: vec![ip("2001:db8:1:1::9")],
        };
        let limiter = RateLimiter::new(&limits, one_connection_each());
        let [first, neighbour, last, next, bot] = [
            "2001:db8:1:1::1",
            "2001:db8:1:1::2",
            "2001:db8:1:1:ffff:ffff:ffff:ffff",
            "2001:db8:1:2::",
            "2001:db8:1:1::9",
        ]
        .map(ip);
        let read = |client| limiter.take(RequestClass::Read, client, 0).is_ok();
        assert_eq!([first, neighbour, last].map(read), [true, false, false]);
        assert!(read(next) && read(bot) && read(bot));
        assert!(limiter.open_connection(first));
        assert!(!limiter.open_connection(last));
        limiter.close_connection(first);
        assert!(limiter.open_connection(last));
    }

    #[test]
    fn many_clients_together_reach_the_limit_of_all_connections() {
        let limits = Limits {
            read_per_minute: 0,
            write_per_minute: 0,
            heavy_per_minute: 0,
            exempt: vec![ip("10.0.0.9")],
        };
        let max = MaxConnections {
            per_client: 2,
            in_total: 3,
        };
        let limiter = RateLimiter::new(&limits, max);
        let [first, second, third, bot] = ["1.1.1.1", "2.2.2.2", "3.3.3.3", "10.0.0.9"].map(ip);
        let open = |client| limiter.open_connection(client);
        assert_eq!([first, first, first].map(open), [true, true, false]);
        assert_eq!([second, second, third].map(open), [true, false, false]);
        assert!(open(bot));
        // Nobody who was refused is remembered.
        assert_eq!(limiter.connections.lock().unwrap().len(), 3);
        limiter.close_connection(bot);
        limiter.close_connection(first);
        assert_eq!([third, second].map(open), [true, false]);
    }

    #[test]
    fn the_client_is_the_first_address_that_is_no_trusted_proxy() {
        let private = TrustProxy::parse(None).unwrap();
        let client = |trust: &TrustProxy, socket, header| trust.client(ip(socket), header);
        assert_eq!(client(&private, "::ffff:10.1.2.3", ""), ip("10.1.2.3"));
        assert_eq!(client(&private, "10.1.2.3", "8.8.8.8"), ip("8.8.8.8"));
        // What the client itself wrote in front is not believed.
        assert_eq!(
            client(&private, "10.1.2.3", "1.1.1.1, 8.8.8.8, 172.16.0.1"),
            ip("8.8.8.8")
        );
        assert_eq!(client(&private, "9.9.9.9", "8.8.8.8"), ip("9.9.9.9"));
        assert_eq!(client(&private, "10.1.2.3", "junk"), ip("10.1.2.3"));
        let one = TrustProxy::parse(Some("1")).unwrap();
        assert_eq!(client(&one, "9.9.9.9", "1.1.1.1, 8.8.8.8"), ip("8.8.8.8"));
        let none = TrustProxy::parse(Some("false")).unwrap();
        assert_eq!(client(&none, "10.1.2.3", "8.8.8.8"), ip("10.1.2.3"));
        let all = TrustProxy::parse(Some("true")).unwrap();
        assert_eq!(client(&all, "9.9.9.9", "1.1.1.1, 8.8.8.8"), ip("1.1.1.1"));
        let listed = TrustProxy::parse(Some("loopback, 9.9.9.0/24")).unwrap();
        assert_eq!(client(&listed, "9.9.9.9", "8.8.8.8"), ip("8.8.8.8"));
        assert_eq!(client(&listed, "9.9.8.9", "8.8.8.8"), ip("9.9.8.9"));
        assert!(TrustProxy::parse(Some("proxyhost")).is_err());
    }
}
