// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! `optn-mm`: run the reference market maker against an OPTN Hedge server.
//!
//! ```text
//! optn-mm new-key     make a wallet of its own for the bot, in the file MM_WIF_FILE
//! optn-mm address     print the bot's funding address and public key
//! optn-mm once        one pass of everything, then exit
//! optn-mm run         loop forever (default)
//! optn-mm solve       loop forever, but only use what others have on offer: settle
//!                     ended options and fill orders that fit each other. It needs one small coin
//! ```
//!
//! Environment:
//! - `OPTN_API_URL`        server base URL, `http://` or `https://` (default `http://127.0.0.1:8080`)
//! - `MM_WIF_FILE`         file holding the bot's WIF, either bare or as JSON `{"wif": ...}` (required)
//! - `MM_NETWORK`          `mainnet` or `chipnet` (default `chipnet`)
//! - `MM_SERIES`           comma list (default `USD-HEDGE-1D,USD-LONG_2X-1D`)
//! - `MM_LOTS`             lots per quote (default 1)
//! - `MM_MID_BPS`          mid premium in bps, positive = short pays long (default 0)
//! - `MM_HALF_SPREAD_BPS`  distance of each quote from mid (default 25)
//! - `MM_TAKE_LOTS`        most lots to take from one on-chain offer, 0 = none (default `MM_LOTS`)
//! - `MM_MAX_FEE_BPS`      highest settlement fee accepted when taking short (default 100)
//! - `MM_SETTLE_MARGIN_BPS` what settling an ended option has to earn, in bps of its strike, or `none` (default 50)
//! - `MM_SETTLE_DAILY_SATS` most BCH to pay for the strikes of ended options in 24 hours, in sats (default 100000000)
//! - `MM_OPTION_DAYS`      end dates of the options to keep on offer, as a comma list of the days they run at least (default none: take back what is on offer)
//! - `MM_OPTION_DOLLAR`    the dollar they are in, out of those that the server takes (default: the first that it names)
//! - `MM_OPTION_SATS`      BCH that one option is about, in sats (default 2000000)
//! - `MM_OPTION_LOTS`      equal options at each price (default 3)
//! - `MM_OPTION_PRICES`    prices of each kind at each end date (default 3)
//! - `MM_OPTION_VOLATILITY` how far BCH moves in a year, in percent (default 70)
//! - `MM_OPTION_MARGIN_BPS` what to ask above the fair premium, in bps of the BCH (default 100)
//! - `MM_OPTION_MAX_SATS`  most BCH the options of each kind are about, on offer and sold (default 100000000)
//! - `MM_HEDGE_MAX_SATS`   take the other side of hedges that the market settles, and pay so much at most for those that are not over, in sats, 0 = none (default 0)
//! - `MM_HEDGE_MARGIN_BPS` what such a hedge has to earn, in bps of the BCH that is protected (default 10)
//! - `MM_SPOT_SATS`        keep a spot order of so many sats on each side of the price, 0 = none (default 0)
//! - `MM_SPOT_DOLLAR`      the dollar they are in, out of those that the server takes (default: the first that it names)
//! - `MM_SPOT_SPREAD_BPS`  how far from the signed price they are (default 100)
//! - `MM_SPOT_MAX_SATS`    most to sell more than to buy in 24 hours, or the other way round, in sats (default 100000000)
//! - `MM_POOLS`            owners of pools to swap with, as a comma list of the hashes of their public keys (default none)
//! - `MM_FILL_LEAST_SATS`  what filling orders that fit each other has to leave, in sats (default 1000)
//! - `MM_ONCHAIN_SERIES`   series in which to keep an on-chain offer on each side, as a comma list (default none)
//! - `MM_ONCHAIN_LOTS`     lots of each of these offers (default `MM_LOTS`)
//! - `MM_DIRECT_HOURS`     how long contracts with free terms run, as a comma list of hours: the bot offers them to both sides, and takes offers of others (default none)
//! - `MM_DIRECT_BCH`       what the bot puts up in each of its offers with free terms, in BCH (default 0.1)
//! - `MM_DIRECT_PREMIUM_BPS` what the other side pays the bot for a contract with free terms, in bps of what the maker puts up (default `MM_HALF_SPREAD_BPS`)
//! - `MM_DIRECT_MAX_SATS`  most satoshis for one contract with free terms (default 100000000)
//! - `MM_EARLY_CLOSE_BPS`  end a contract early when the other side proposes that and the bot loses no more than this, in bps of what it is worth, or `none` (default none)
//! - `MM_SPARE_COINS`      coins of the size of a quote to have ready: the bot splits large coins and merges small ones for it, 0 = never (default 3)
//! - `MM_TEST_COINS_SATS`  test coins for each address that asks the server for some, not on mainnet, 0 = none (default 0)
//! - `MM_TEST_COINS_DAILY_SATS` most test coins to give away in 24 hours, in sats (default 2000000000)
//! - `MM_POLL_SECONDS`     funding check interval (default 5)
//! - `MM_REQUOTE_SECONDS`  quote refresh interval (default 30)

use optn_core::address::Network;
use optn_core::crypto::{wif_of, Key};
use optn_core::oracle::Oracle;
use optn_core::premium::USUAL_VOLATILITY;
use optn_core::solver::Pool;
use optn_core::tokens::{dollar_token, DollarToken};
use optn_mm::coins::Gifts;
use optn_mm::direct::Desk;
use optn_mm::hedges::LongSide;
use optn_mm::http::{randomize, Endpoint};
use optn_mm::keeper::dollar_oracle;
use optn_mm::onchain::Board;
use optn_mm::solver::Market;
use optn_mm::spot::Stand;
use optn_mm::writer::Shelf;
use optn_mm::{Bot, Config};
use std::io::Write;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_num<T: std::str::FromStr>(name: &str, default: T) -> Result<T, String> {
    match std::env::var(name).ok().filter(|v| !v.trim().is_empty()) {
        None => Ok(default),
        Some(v) => v
            .trim()
            .parse()
            .map_err(|_| format!("{name} is not a valid number: {v}")),
    }
}

/// A comma list. Empty entries do not count.
fn env_list(name: &str, default: &str) -> Vec<String> {
    let list = env_or(name, default);
    let entries = list.split(',').map(str::trim);
    let entries = entries.filter(|entry| !entry.is_empty());
    entries.map(String::from).collect()
}

/// The offers with free terms to make and to take, if any.
fn desk(half_spread_bps: i32) -> Result<Option<Desk>, String> {
    let hours = env_list("MM_DIRECT_HOURS", "");
    let hours: Result<Vec<i64>, _> = hours.iter().map(|hours| hours.parse()).collect();
    let desk = Desk {
        hours: hours.map_err(|_| "MM_DIRECT_HOURS is a list of numbers, such as 2,24,168")?,
        collateral_bch: env_num("MM_DIRECT_BCH", 0.1)?,
        premium_bps: env_num("MM_DIRECT_PREMIUM_BPS", half_spread_bps.into())?,
        most_satoshis: env_num("MM_DIRECT_MAX_SATS", 100_000_000)?,
    };
    if desk.hours.is_empty() {
        return Ok(None);
    }
    // The server refuses what is outside of this.
    let is_enough = desk.collateral_bch > 0.0005;
    if !is_enough || !(-500..=500).contains(&desk.premium_bps) {
        return Err(
            "MM_DIRECT_PREMIUM_BPS is at most 500, and MM_DIRECT_BCH more than 0.0005".into(),
        );
    }
    Ok(Some(desk))
}

/// The offers to keep on the chain, if any.
fn board(lots: u32) -> Result<Option<Board>, String> {
    let board = Board {
        series: env_list("MM_ONCHAIN_SERIES", ""),
        lots: env_num("MM_ONCHAIN_LOTS", lots.into())?,
    };
    if board.lots < 1 {
        return Err("MM_ONCHAIN_LOTS must be at least 1".into());
    }
    Ok(Some(board).filter(|board| !board.series.is_empty()))
}

/// The test coins to give away, if any.
fn gifts(network: Network) -> Result<Option<Gifts>, String> {
    let gifts = Gifts {
        satoshis: env_num("MM_TEST_COINS_SATS", 0)?,
        daily_satoshis: env_num("MM_TEST_COINS_DAILY_SATS", 2_000_000_000)?,
    };
    if gifts.satoshis <= 0 {
        return Ok(None);
    }
    if network == Network::Mainnet {
        return Err("MM_TEST_COINS_SATS: coins of mainnet are not for giving away".into());
    }
    Ok(Some(gifts))
}

/// The dollar that a setting names, if it names one.
fn dollar(name: &str, network: Network) -> Result<Option<&'static DollarToken>, String> {
    let symbol = env_or(name, "");
    let symbol = symbol.trim();
    if symbol.is_empty() {
        return Ok(None);
    }
    let dollar = dollar_token(network, symbol);
    let dollar = dollar.ok_or_else(|| format!("{name}: the bot does not know {symbol}"))?;
    Ok(Some(dollar))
}

/// The spot orders to keep on offer, if any.
fn stand(network: Network) -> Result<Option<Stand>, String> {
    let stand = Stand {
        dollar: dollar("MM_SPOT_DOLLAR", network)?,
        satoshis: env_num("MM_SPOT_SATS", 0)?,
        spread_bps: env_num("MM_SPOT_SPREAD_BPS", 100)?,
        most_satoshis: env_num("MM_SPOT_MAX_SATS", 100_000_000)?,
    };
    if stand.satoshis <= 0 {
        return Ok(None);
    }
    stand.validate().map_err(|e| format!("MM_SPOT: {e}"))?;
    Ok(Some(stand))
}

/// Where others have something to swap with.
fn market() -> Result<Market, String> {
    let market = Market {
        pool_owners: env_list("MM_POOLS", ""),
        least_satoshis: env_num("MM_FILL_LEAST_SATS", 1_000)?,
    };
    for owner in &market.pool_owners {
        Pool::locking_bytecode_of(owner).map_err(|e| format!("MM_POOLS: {e}"))?;
    }
    if market.least_satoshis < 0 {
        return Err("MM_FILL_LEAST_SATS must not be negative".into());
    }
    Ok(market)
}

/// The options to keep on offer, if any.
fn shelf(network: Network) -> Result<Option<Shelf>, String> {
    let days = env_list("MM_OPTION_DAYS", "");
    let days: Result<Vec<i64>, _> = days.iter().map(|day| day.parse()).collect();
    let shelf = Shelf {
        dollar: dollar("MM_OPTION_DOLLAR", network)?,
        days: days.map_err(|_| "MM_OPTION_DAYS is a list of numbers, such as 1,7,30")?,
        satoshis: env_num("MM_OPTION_SATS", 2_000_000)?,
        lots: env_num("MM_OPTION_LOTS", 3)?,
        prices: env_num("MM_OPTION_PRICES", 3)?,
        volatility: env_num("MM_OPTION_VOLATILITY", USUAL_VOLATILITY)?,
        margin_bps: env_num("MM_OPTION_MARGIN_BPS", 100)?,
        most_satoshis: env_num("MM_OPTION_MAX_SATS", 100_000_000)?,
    };
    if shelf.days.is_empty() {
        return Ok(None);
    }
    shelf.validate().map_err(|e| format!("MM_OPTION: {e}"))?;
    Ok(Some(shelf))
}

/// The hedges to take the other side of, if any.
fn long_side() -> Result<Option<LongSide>, String> {
    let long_side = LongSide {
        most_satoshis: env_num("MM_HEDGE_MAX_SATS", 0)?,
        margin_bps: env_num("MM_HEDGE_MARGIN_BPS", 10)?,
        volatility: env_num("MM_OPTION_VOLATILITY", USUAL_VOLATILITY)?,
    };
    if long_side.most_satoshis <= 0 {
        return Ok(None);
    }
    if long_side.volatility == 0 {
        return Err("MM_OPTION_VOLATILITY: without it no right is worth anything".into());
    }
    Ok(Some(long_side))
}

fn key_file() -> Result<String, String> {
    std::env::var("MM_WIF_FILE").map_err(|_| "MM_WIF_FILE is required".to_string())
}

/// Writes a new key into a file that nobody else can read. It never replaces one.
fn make_key(network: Network) -> Result<String, String> {
    let path = key_file()?;
    let mut secret = [0; 32];
    randomize(&mut secret).map_err(|e| e.to_string())?;
    let wif = wif_of(&secret, network == Network::Mainnet)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(&path);
    let written = file.and_then(|mut file| writeln!(file, "{wif}"));
    written.map_err(|e| format!("write {path}: {e}"))?;
    Ok(path)
}

fn load_key() -> Result<Key, String> {
    let path = key_file()?;
    let raw = std::fs::read_to_string(&path).map_err(|e| format!("read {path}: {e}"))?;
    let wif = match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(v) if v.get("wif").and_then(|w| w.as_str()).is_some() => {
            v["wif"].as_str().unwrap().to_string()
        }
        _ => raw.trim().to_string(),
    };
    Key::from_wif(&wif).map_err(|e| e.to_string())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn print_log(lines: Result<Vec<String>, String>) {
    match lines {
        Ok(lines) => lines.iter().for_each(|l| println!("{l}")),
        Err(e) => eprintln!("error: {e}"),
    }
}

/// What others are waiting for right now.
fn check_in(bot: &mut Bot) {
    print_log(bot.handle_funding(now_ms() / 1_000));
    print_log(bot.close_early(now_ms() / 1_000));
    print_log(bot.give_test_coins(now_ms() / 1_000));
}

/// Everything that can wait for half a minute.
fn look_around(bot: &mut Bot, dollar: &Oracle) {
    print_log(bot.prepare_coins(now_ms() / 1_000));
    print_log(bot.refresh_quotes(now_ms()));
    print_log(bot.post_offers(now_ms() / 1_000));
    print_log(bot.take_offers(now_ms() / 1_000));
    print_log(bot.trade_directly(now_ms()));
    print_log(bot.trade_spot(dollar, now_ms() / 1_000));
    print_log(bot.watch_hedges(dollar, now_ms() / 1_000));
    print_log(bot.settle_options(dollar, now_ms() / 1_000));
    print_log(bot.cross_orders(now_ms() / 1_000));
    print_log(bot.take_hedges(dollar, now_ms() / 1_000));
    print_log(bot.write_options(dollar, now_ms() / 1_000));
}

fn run() -> Result<(), String> {
    let command = std::env::args().nth(1).unwrap_or_else(|| "run".to_string());
    let network = match env_or("MM_NETWORK", "chipnet").as_str() {
        "mainnet" => Network::Mainnet,
        "chipnet" | "testnet" => Network::Chipnet,
        other => {
            return Err(format!(
                "MM_NETWORK must be mainnet or chipnet, not {other}"
            ))
        }
    };
    if command == "new-key" {
        println!("made a new key in {}", make_key(network)?);
    }
    let lots = env_num("MM_LOTS", 1u32)?;
    let half_spread_bps = env_num("MM_HALF_SPREAD_BPS", 25i32)?;
    let settle_margin_bps = match env_or("MM_SETTLE_MARGIN_BPS", "50").as_str() {
        "none" => None,
        _ => Some(env_num("MM_SETTLE_MARGIN_BPS", 50u32)?),
    };
    let long_side = long_side()?;
    if long_side.is_some() && settle_margin_bps.is_none() {
        return Err("MM_HEDGE_MAX_SATS: with MM_SETTLE_MARGIN_BPS=none the bot would not settle the hedges it takes".into());
    }
    let config = Config {
        series: env_list("MM_SERIES", "USD-HEDGE-1D,USD-LONG_2X-1D"),
        lots,
        mid_bps: env_num("MM_MID_BPS", 0i32)?,
        half_spread_bps,
        take_lots: env_num("MM_TAKE_LOTS", lots)?,
        max_fee_bps: env_num("MM_MAX_FEE_BPS", 100u32)?,
        settle_margin_bps,
        settle_daily_satoshis: env_num("MM_SETTLE_DAILY_SATS", 100_000_000i64)?,
        shelf: shelf(network)?,
        long_side,
        stand: stand(network)?,
        market: market()?,
        board: board(lots)?,
        desk: desk(half_spread_bps)?,
        early_close_bps: match env_or("MM_EARLY_CLOSE_BPS", "none").as_str() {
            "none" => None,
            _ => Some(env_num("MM_EARLY_CLOSE_BPS", 0u32)?),
        },
        spare_coins: env_num("MM_SPARE_COINS", 3)?,
        gifts: gifts(network)?,
        network,
    };
    if config.lots == 0 || config.half_spread_bps < 0 {
        return Err("MM_LOTS must be at least 1 and MM_HALF_SPREAD_BPS not negative".into());
    }
    let api = Endpoint::parse(&env_or("OPTN_API_URL", "http://127.0.0.1:8080"))
        .map_err(|e| e.to_string())?;
    let mut bot = Bot::new(api, load_key()?, config);
    let dollar = dollar_oracle();
    let requote = Duration::from_secs(env_num("MM_REQUOTE_SECONDS", 30u64)?.max(1));

    match command.as_str() {
        "address" | "new-key" => {
            println!("address {}", bot.address);
            println!("pubkey  {}", bot.key.public_key_hex());
            Ok(())
        }
        "once" => {
            check_in(&mut bot);
            look_around(&mut bot, &dollar);
            Ok(())
        }
        "solve" => {
            println!("optn-mm solving from {}", bot.address);
            loop {
                print_log(bot.settle_through_market(now_ms() / 1_000));
                print_log(bot.cross_orders(now_ms() / 1_000));
                std::thread::sleep(requote);
            }
        }
        "run" => {
            let poll = Duration::from_secs(env_num("MM_POLL_SECONDS", 5u64)?.max(1));
            println!(
                "optn-mm quoting {:?} from {}",
                bot.config.series, bot.address
            );
            let mut last_quote: Option<Instant> = None;
            loop {
                check_in(&mut bot);
                if last_quote.is_none_or(|t| t.elapsed() >= requote) {
                    look_around(&mut bot, &dollar);
                    last_quote = Some(Instant::now());
                }
                std::thread::sleep(poll);
            }
        }
        other => Err(format!(
            "unknown command {other} (new-key | address | once | run | solve)"
        )),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("optn-mm: {e}");
        std::process::exit(1);
    }
}
