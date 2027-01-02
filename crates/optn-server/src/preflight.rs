// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! `optn-server preflight`: checks a deployment before it takes real money. It
//! goes through the settings and every outside service they name, changes
//! nothing and prints no payout address.

use crate::app::App;
use crate::chain::{Chain, Tip};
use crate::config::Config;
use crate::electrum::Electrum;
use crate::guard::{Reading, Way};
use crate::orderbook::MAX_START_AGE_PERIODS;
use crate::store::Store;
use optn_core::address::Network;
use optn_core::oracle::iso_time;
use optn_core::series::{tenor_seconds, TENORS};
use optn_core::{bail, Error, Result};
use std::path::{absolute, Path};
use std::process::ExitCode;
use std::time::Duration;
use tokio::time::timeout;

/// Above this order size it warns: nobody outside the project has audited this
/// server yet.
const UNAUDITED_MAX_LOTS: i64 = 100;
const MAX_HEIGHT_SPREAD: i64 = 2;
/// The median time past trails real time by about an hour; a server further
/// behind is not in sync.
const MAX_CLOCK_LAG_SECONDS: i64 = 4 * 3_600;
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Default)]
struct Report(Vec<(String, Level, String)>);

impl Report {
    fn add(&mut self, name: impl Into<String>, level: Level, detail: impl Into<String>) {
        self.0.push((name.into(), level, detail.into()));
    }

    /// `ok` when the check holds, else `otherwise`.
    fn check(&mut self, name: &str, holds: bool, otherwise: Level, detail: impl Into<String>) {
        self.add(name, if holds { Level::Ok } else { otherwise }, detail);
    }

    fn count(&self, level: Level) -> usize {
        self.0
            .iter()
            .filter(|(_, found, _)| *found == level)
            .count()
    }
}

pub async fn run() -> Result<ExitCode> {
    let config = Config::from_env()?;
    let servers = config.electrum_servers.clone().unwrap_or_default();
    let chains: Vec<(String, Chain)> = servers
        .into_iter()
        .map(|server| {
            let name = server.to_string();
            (
                name,
                Chain::from(Electrum::new(vec![server], config.network)),
            )
        })
        .collect();
    let app = App::new(config, Store::in_memory()?)?;
    let report = check(&app, &chains).await;
    for (name, level, detail) in &report.0 {
        let level = format!("{level:?}").to_uppercase();
        println!("{level:<4} {name}: {detail}");
    }
    let failed = report.count(Level::Fail);
    let (warned, fine) = (report.count(Level::Warn), report.count(Level::Ok));
    println!("\n{failed} failed, {warned} to read, {fine} ok");
    Ok(if failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

async fn check(app: &App, chains: &[(String, Chain)]) -> Report {
    let config = &app.config;
    let mut report = Report::default();
    let on_mainnet = config.network == Network::Mainnet;
    report.check("network", on_mainnet, Level::Warn, config.network.as_str());
    match config.fees.recipients.len() {
        0 => report.add(
            "settlement fee",
            Level::Warn,
            "no OPTN_HEDGE_FEE_RECIPIENT_* address is set, so contracts carry no fee",
        ),
        count => report.add(
            "settlement fee",
            Level::Ok,
            format!("{count} recipient(s) set"),
        ),
    }
    if config.own_oracle_keys.is_empty() {
        let detail = "contracts lock to the public oracle key only";
        report.add("settlement oracle", Level::Ok, detail);
    } else {
        let detail = "OPTN_ORACLE_PUBLIC_KEYS is set: OPTN would sign settlement prices";
        report.add("settlement oracle", Level::Warn, detail);
    }

    check_chain(app, chains, &mut report).await;
    check_prices(app, &mut report).await;

    match try_writing(&config.data_dir) {
        Ok(()) => report.add("database", Level::Ok, "DATA_DIR is writable"),
        Err(error) => report.add("database", Level::Fail, error),
    }
    match &config.backup_dir {
        None => report.add("backups", Level::Fail, "BACKUP_DIR is off"),
        Some(dir) if is_inside(dir, &config.data_dir) => report.add(
            "backups",
            Level::Warn,
            "backups are on the same disk as the database; copy them to another machine",
        ),
        Some(_) => {
            let minutes = config.backup_interval.as_secs() / 60;
            report.add("backups", Level::Ok, format!("every {minutes} minutes"));
        }
    }
    let automatic = config.settlement_auto_broadcast;
    let detail = if automatic {
        "on"
    } else {
        "SETTLEMENT_AUTO_BROADCAST is off; payouts need somebody to send them"
    };
    report.check("automatic settlement", automatic, Level::Warn, detail);
    let is_unaudited = on_mainnet && config.onchain_offers;
    let detail = match config.onchain_offers {
        true if is_unaudited => "on; nobody outside the project has audited their contract yet",
        true => "on",
        false => "off",
    };
    report.check("on-chain offers", !is_unaudited, Level::Warn, detail);
    for (name, dollars) in [
        ("options", &config.option_dollars),
        ("spot orders", &config.spot_dollars),
    ] {
        let dollars: Vec<_> = dollars.iter().map(|dollar| dollar.symbol).collect();
        let is_unaudited = on_mainnet && !dollars.is_empty();
        let detail = match dollars.join(" and ") {
            none if none.is_empty() => "off".to_string(),
            dollars if on_mainnet => format!(
                "in {dollars}, each of them no larger than MAX_ORDER_LOTS; nobody outside the project has audited their contract yet"
            ),
            dollars => format!("in {dollars}"),
        };
        report.check(name, !is_unaudited, Level::Warn, detail);
    }
    let lots = config.max_order_lots;
    let detail = if lots <= UNAUDITED_MAX_LOTS {
        format!("MAX_ORDER_LOTS is {lots}")
    } else {
        format!("MAX_ORDER_LOTS is {lots}; keep it at {UNAUDITED_MAX_LOTS} or less until this server has had an outside audit")
    };
    let is_small = lots <= UNAUDITED_MAX_LOTS;
    report.check("order size limit", is_small, Level::Warn, detail);
    report
}

async fn within<T>(work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    let seconds = TIMEOUT.as_secs();
    timeout(TIMEOUT, work)
        .await
        .unwrap_or_else(|_| bail!("no answer in {seconds} seconds"))
}

async fn check_chain(app: &App, chains: &[(String, Chain)], report: &mut Report) {
    if chains.is_empty() {
        let detail = "ELECTRUM_SERVERS=none: nothing on chain can be checked or sent";
        return report.add("chain access", Level::Fail, detail);
    }
    let tips = crate::chain::all(chains.iter().map(|(_, chain)| within(chain.tip()))).await;
    let mut heights: Vec<i64> = tips.iter().flatten().map(|tip| tip.height).collect();
    heights.sort_unstable();
    let middle = heights.get(heights.len() / 2).copied().unwrap_or_default();
    let agrees = |height: i64| (height - middle).abs() <= MAX_HEIGHT_SPREAD;
    // With two that agree, the server does without the others.
    let enough = heights.iter().filter(|height| agrees(**height)).count() >= 2;
    for ((server, _), tip) in chains.iter().zip(tips) {
        let name = format!("chain {server}");
        match tip {
            Ok(Tip {
                height,
                median_time_past,
            }) => {
                let lag = app.now_seconds() - median_time_past;
                let detail = format!("height {height}, median time {} minutes ago", lag / 60);
                let is_up_to_date = lag <= MAX_CLOCK_LAG_SECONDS && (agrees(height) || !enough);
                report.check(&name, is_up_to_date, Level::Warn, detail);
            }
            Err(error) if enough => report.add(name, Level::Warn, error),
            Err(error) => report.add(name, Level::Fail, error),
        }
    }
    if heights.len() < 2 {
        let detail = "fewer than two Electrum servers answer";
        report.add("chain redundancy", Level::Warn, detail);
    } else if !enough {
        let detail = format!("servers report heights {heights:?}");
        report.add("chain agreement", Level::Fail, detail);
    }
    let Some(nodes) = app.chain.as_ref().and_then(|chain| chain.nodes.as_ref()) else {
        let detail = "none is listed, so no payout goes out while every Electrum server is away";
        return report.add("nodes", Level::Warn, detail);
    };
    nodes.look().await;
    let seen = nodes.seen();
    let height = seen.height.unwrap_or_default();
    let detail = format!(
        "{} of {} own ones answer and {} of {} public ones, height {height}",
        seen.own_answering, seen.own_listed, seen.public_answering, seen.public_asked
    );
    report.check(
        "nodes",
        seen.is_well() && (agrees(height) || !enough),
        Level::Warn,
        detail,
    );
}

async fn check_prices(app: &App, report: &mut Report) {
    let longest = TENORS.map(tenor_seconds).into_iter().max().unwrap_or(0);
    app.refresh_reference().await;
    for unit in &app.config.series_units {
        let Ok(oracle) = app.prices.oracle_for_unit(unit) else {
            report.add(
                format!("oracle {unit}"),
                Level::Fail,
                "no oracle in the catalog",
            );
            continue;
        };
        let last_start = oracle.latest_safe_maturity() - longest;
        let date = &iso_time(last_start)[..10];
        report.check(
            &format!("oracle {unit} end date"),
            last_start > app.now_seconds(),
            Level::Warn,
            format!("every series can open until {date}"),
        );
        let name = format!("oracle {unit} price");
        let tick = match within(app.prices.latest_tick(oracle)).await {
            Ok(tick) => tick,
            Err(error) => {
                report.add(name, Level::Fail, error);
                continue;
            }
        };
        let age = app.now_seconds() - tick.message_timestamp;
        let fresh = age <= MAX_START_AGE_PERIODS * oracle.attestation_period_ms / 1_000;
        let detail = format!("{}, signed {age} seconds ago", tick.human_price);
        report.check(&name, fresh, Level::Fail, detail);
        if unit != "USD" {
            continue;
        }
        let name = "Chainlink check";
        if app.config.chainlink_rpc_urls.is_empty() {
            report.add(name, Level::Warn, "switched off");
            continue;
        }
        let now = app.now_ms();
        for (way, reading) in app.guard.status(None, now).ways {
            check_way(way, reading, now, report);
        }
        match app.guard.check(unit, tick.human_price, now) {
            Ok(()) => report.add(name, Level::Ok, "agrees"),
            Err(reason) => report.add(name, Level::Fail, reason.to_string()),
        }
    }
}

/// A failure on one way is a warning only, because the other one may stand in.
fn check_way(way: Way, reading: Reading, now_ms: i64, report: &mut Report) {
    let is_fresh = reading.newest.is_some_and(|newest| newest.is_fresh(now_ms));
    let is_well = is_fresh && reading.last_error.is_none();
    let price = reading.newest.map(|newest| {
        let minutes = (now_ms - newest.at_ms).max(0) / 60_000;
        format!("{:.2}, {minutes} minutes old", newest.price)
    });
    let detail: Vec<_> = price.into_iter().chain(reading.last_error).collect();
    let name = format!("Chainlink on {}", way.name());
    report.check(&name, is_well, Level::Warn, detail.join("; "));
}

fn try_writing(dir: &Path) -> Result<()> {
    let probe = dir.join(format!(".preflight-{}", std::process::id()));
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&probe, ""))
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|error| Error::new(format!("{}: {error}", dir.display())))
}

fn is_inside(dir: &Path, parent: &Path) -> bool {
    match (absolute(dir), absolute(parent)) {
        (Ok(dir), Ok(parent)) => dir.starts_with(parent),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delphi::tests::coin;
    use crate::nodes::tests::{world_with, Manners};
    use crate::testing::{payment_of, FakeChain, TempDir, DAY, START};
    use optn_core::address::p2pkh_address;
    use std::sync::Arc;

    /// A deployment ready for mainnet, except for what a test changes. The
    /// tests cannot sign for a public oracle, so theirs always gives a warning.
    struct Deployment {
        dir: TempDir,
        settings: Vec<(&'static str, String)>,
        chainlink_usd: i64,
        /// Minutes since the price on the Bitcoin Cash chain.
        delphi_age: Option<i64>,
        price_age: i64,
        tips: Vec<Option<Tip>>,
        nodes: [Manners; 2],
    }

    impl Deployment {
        fn new() -> Deployment {
            let dir = TempDir::new();
            let path = |name: &str| dir.path().join(name).to_str().unwrap().to_string();
            let fee = |byte| p2pkh_address("bitcoincash", &[byte; 20]);
            let tip = Tip {
                height: 900_000,
                median_time_past: START - 3_600,
            };
            Deployment {
                settings: vec![
                    ("BCH_NETWORK", "mainnet".into()),
                    ("OPTN_HEDGE_FEE_RECIPIENT_1", fee(1)),
                    ("OPTN_HEDGE_FEE_RECIPIENT_2", fee(2)),
                    ("CHAINLINK_BSC_RPC_URLS", "https://node".into()),
                    ("DATA_DIR", path("data")),
                    ("BACKUP_DIR", path("backups")),
                    ("MAX_ORDER_LOTS", "100".into()),
                ],
                dir,
                chainlink_usd: 400,
                delphi_age: Some(60),
                price_age: 120,
                tips: vec![Some(tip); 2],
                nodes: [Manners::Honest; 2],
            }
        }

        fn set(mut self, name: &'static str, value: &str) -> Deployment {
            self.settings.retain(|(known, _)| *known != name);
            self.settings.push((name, value.into()));
            self
        }

        fn tip(mut self, server: usize, change: impl Fn(&mut Tip)) -> Deployment {
            change(self.tips[server].as_mut().unwrap());
            self
        }

        async fn report(&self) -> Report {
            let settings: Vec<_> = self
                .settings
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            let (world, _) = world_with(&self.nodes, &settings).await;
            world.set_clock((START + self.price_age) * 1_000);
            if let Some(minutes) = self.delphi_age {
                let said_at = START + self.price_age - minutes * 60;
                world.chain.add(payment_of(vec![coin(40_000, said_at)]));
            }
            world.chainlink_reports(self.chainlink_usd).await;
            let chain = |(index, tip): (usize, &Option<Tip>)| {
                let fake = FakeChain::default();
                match tip {
                    Some(tip) => fake.ledger().tip = *tip,
                    None => fake.ledger().offline = true,
                }
                (format!("server-{index}"), Chain::from(Arc::new(fake)))
            };
            let chains: Vec<_> = self.tips.iter().enumerate().map(chain).collect();
            let report = check(&world.app, &chains).await;
            // The report may be pasted anywhere, so it names no fee address.
            let text = format!("{:?}", report.0);
            for recipient in &world.app.config.fees.recipients {
                assert!(!text.contains(&recipient.address));
            }
            report
        }

        /// What it finds besides the warning about the oracle.
        async fn findings(&self) -> Vec<(String, Level)> {
            let mut findings = self.report().await.0;
            findings.retain(|(name, level, _)| *level != Level::Ok && name != "settlement oracle");
            let finding = |(name, level, _)| (name, level);
            findings.into_iter().map(finding).collect()
        }
    }

    #[tokio::test]
    async fn a_complete_deployment_passes() {
        let deployment = Deployment::new();
        assert_eq!(deployment.findings().await, []);
        let report = deployment.report().await;
        let checks: Vec<&str> = report.0.iter().map(|(name, _, _)| name.as_str()).collect();
        let expected = [
            "network",
            "settlement fee",
            "settlement oracle",
            "chain server-0",
            "chain server-1",
            "nodes",
            "oracle USD end date",
            "oracle USD price",
            "Chainlink on BNB Chain",
            "Chainlink on the Bitcoin Cash chain",
            "Chainlink check",
            "database",
            "backups",
            "automatic settlement",
            "on-chain offers",
            "options",
            "spot orders",
            "order size limit",
        ];
        assert_eq!(checks, expected);
        // Checking leaves nothing behind.
        assert!(std::fs::read_dir(deployment.dir.path().join("data"))
            .unwrap()
            .next()
            .is_none());
    }

    #[tokio::test]
    async fn what_is_missing_is_named() {
        use Level::{Fail, Warn};
        let new = Deployment::new;
        let without_fees = new()
            .set("OPTN_HEDGE_FEE_RECIPIENT_1", "")
            .set("OPTN_HEDGE_FEE_RECIPIENT_2", "");
        let mut other_price = new();
        other_price.chainlink_usd = 420;
        let mut old_price = new();
        old_price.price_age = 121;
        let mut old_delphi = new();
        old_delphi.delphi_age = Some(61);
        let mut no_delphi = new();
        no_delphi.delphi_age = None;
        let mut other_nodes = new();
        other_nodes.nodes = [Manners::Ahead; 2];
        let inside = new();
        let data_dir = inside.dir.path().join("data/backups");
        let inside = inside.set("BACKUP_DIR", data_dir.to_str().unwrap());
        let file = new();
        std::fs::write(file.dir.path().join("file"), "").unwrap();
        let in_a_file = file.dir.path().join("file/data");
        let no_database = file.set("DATA_DIR", in_a_file.to_str().unwrap());
        for (deployment, name, level) in [
            (without_fees, "settlement fee", Warn),
            (other_price, "Chainlink check", Fail),
            (
                new().set("CHAINLINK_BSC_RPC_URLS", "off"),
                "Chainlink check",
                Warn,
            ),
            (old_price, "oracle USD price", Fail),
            (old_delphi, "Chainlink on the Bitcoin Cash chain", Warn),
            (no_delphi, "Chainlink on the Bitcoin Cash chain", Warn),
            (new().set("PUBLIC_NODES", "none"), "nodes", Warn),
            (new().set("OWN_NODES", "127.0.0.1:1"), "nodes", Warn),
            (other_nodes, "nodes", Warn),
            (new().set("BACKUP_DIR", "off"), "backups", Fail),
            (inside, "backups", Warn),
            (no_database, "database", Fail),
            (
                new().set("SETTLEMENT_AUTO_BROADCAST", "false"),
                "automatic settlement",
                Warn,
            ),
            (new().set("ONCHAIN_OFFERS", "on"), "on-chain offers", Warn),
            (new().set("OPTION_DOLLAR", "PUSD,MUSD"), "options", Warn),
            (new().set("SPOT_DOLLAR", "PUSD"), "spot orders", Warn),
            (new().set("MAX_ORDER_LOTS", "101"), "order size limit", Warn),
            (new().set("SERIES_UNITS", "USD,XYZ"), "oracle XYZ", Fail),
        ] {
            assert_eq!(deployment.findings().await, [(name.to_string(), level)]);
        }
        // The price token exists on mainnet only, so nobody looks for it here.
        let mut chipnet = new()
            .set("BCH_NETWORK", "chipnet")
            .set(
                "OPTN_HEDGE_FEE_RECIPIENT_1",
                &p2pkh_address("bchtest", &[1; 20]),
            )
            .set("OPTN_HEDGE_FEE_RECIPIENT_2", "");
        chipnet.delphi_age = None;
        assert_eq!(chipnet.findings().await, [("network".to_string(), Warn)]);
    }

    #[tokio::test]
    async fn chain_servers_have_to_answer_and_agree() {
        use Level::{Fail, Warn};
        let new = Deployment::new;
        assert!(new()
            .tip(1, |tip| tip.height += 2)
            .findings()
            .await
            .is_empty());
        let apart = new().tip(1, |tip| tip.height += 3).findings().await;
        assert_eq!(apart, [("chain agreement".to_string(), Fail)]);
        // The clock of the tests is 120 seconds after the first price.
        let lag = |seconds| move |tip: &mut Tip| tip.median_time_past = START + 120 - seconds;
        let limit = MAX_CLOCK_LAG_SECONDS;
        assert!(new().tip(0, lag(limit)).findings().await.is_empty());
        let behind = new().tip(0, lag(limit + 1)).findings().await;
        assert_eq!(behind, [("chain server-0".to_string(), Warn)]);
        let mut one_offline = new();
        one_offline.tips[1] = None;
        let expected = [
            ("chain server-1".to_string(), Fail),
            ("chain redundancy".to_string(), Warn),
        ];
        assert_eq!(one_offline.findings().await, expected);
        // With two that agree, a third may be away or behind.
        let three = || {
            let mut deployment = new();
            deployment.tips.push(deployment.tips[0]);
            deployment
        };
        let mut third_is_away = three();
        third_is_away.tips[2] = None;
        let findings = third_is_away.findings().await;
        assert_eq!(findings, [("chain server-2".to_string(), Warn)]);
        let behind = |blocks| three().tip(0, move |tip| tip.height -= blocks);
        assert_eq!(behind(2).findings().await, []);
        let findings = behind(3).findings().await;
        assert_eq!(findings, [("chain server-0".to_string(), Warn)]);
        let all_apart = behind(3).tip(1, |tip| tip.height += 3).findings().await;
        assert_eq!(all_apart, [("chain agreement".to_string(), Fail)]);
        let mut none = new();
        none.tips.clear();
        assert_eq!(none.findings().await, [("chain access".to_string(), Fail)]);
    }

    #[tokio::test]
    async fn it_warns_before_the_oracle_ends() {
        let (longest, margin) = (90 * DAY, 3 * DAY);
        for (seconds_left, expected) in [(1, 0), (0, 1)] {
            let ending = START + 120 + longest + margin + seconds_left;
            let deployment =
                Deployment::new().set("OPTN_ORACLE_ENDING_TIMESTAMP", &ending.to_string());
            let findings = deployment.findings().await;
            assert_eq!(findings.len(), expected, "{findings:?}");
        }
    }
}
