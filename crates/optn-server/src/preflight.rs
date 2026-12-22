//! `optn-server preflight`: checks a deployment before it takes real money. It
//! goes through the settings and every outside service they name, changes
//! nothing and prints no payout address.

use crate::app::App;
use crate::chain::{Chain, Electrum, Tip};
use crate::config::Config;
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

/// Above this order size it warns: nobody outside the project has audited the
/// on-chain offer covenant yet.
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
            let name = format!("{}:{}", server.host, server.port);
            (name, Chain::Electrum(Electrum::new(vec![server])))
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
            Level::Fail,
            "no OPTN_HEDGE_FEE_RECIPIENT_* address is set",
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
    let lots = config.max_order_lots;
    let detail = if lots <= UNAUDITED_MAX_LOTS {
        format!("MAX_ORDER_LOTS is {lots}")
    } else {
        format!("MAX_ORDER_LOTS is {lots}; keep it at {UNAUDITED_MAX_LOTS} or less until the on-chain offer covenant has had an outside audit")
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
    let mut heights = Vec::new();
    for ((server, _), tip) in chains.iter().zip(tips) {
        let name = format!("chain {server}");
        match tip {
            Ok(Tip {
                height,
                median_time_past,
            }) => {
                heights.push(height);
                let lag = app.now_seconds() - median_time_past;
                let detail = format!("height {height}, median time {} minutes ago", lag / 60);
                report.check(&name, lag <= MAX_CLOCK_LAG_SECONDS, Level::Warn, detail);
            }
            Err(error) => report.add(name, Level::Fail, error),
        }
    }
    let (lowest, highest) = (heights.iter().min(), heights.iter().max());
    if let (Some(lowest), Some(highest)) = (lowest, highest) {
        if highest - lowest > MAX_HEIGHT_SPREAD {
            let detail = format!("servers report heights {heights:?}");
            report.add("chain agreement", Level::Fail, detail);
        }
    }
    if heights.len() < 2 {
        let detail = "fewer than two Electrum servers answer";
        report.add("chain redundancy", Level::Warn, detail);
    }
}

async fn check_prices(app: &App, report: &mut Report) {
    let longest = TENORS.map(tenor_seconds).into_iter().max().unwrap_or(0);
    app.guard.refresh().await;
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
        match app.guard.check(unit, tick.human_price, app.now_ms()) {
            Ok(()) => report.add(name, Level::Ok, "agrees"),
            Err(reason) => {
                let status = app.guard.status(None, app.now_ms());
                let last_error = status.last_error.map(|error| format!(" ({error})"));
                let detail = format!("{reason}{}", last_error.unwrap_or_default());
                report.add(name, Level::Fail, detail);
            }
        }
    }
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
