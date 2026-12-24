//! `optn-mm`: run the reference market maker against an OPTN Hedge server.
//!
//! ```text
//! optn-mm address     print the bot's funding address and public key
//! optn-mm once        one pass of everything, then exit
//! optn-mm run         loop forever (default)
//! ```
//!
//! Environment:
//! - `OPTN_API_URL`        server base URL, `http://` only (default `http://127.0.0.1:8080`)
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
//! - `MM_OPTION_SATS`      BCH that one option is about, in sats (default 1000000)
//! - `MM_OPTION_LOTS`      equal options at each price (default 5)
//! - `MM_OPTION_PRICES`    prices of each kind at each end date (default 3)
//! - `MM_OPTION_VOLATILITY` how far BCH moves in a year, in percent (default 70)
//! - `MM_OPTION_MARGIN_BPS` what to ask above the fair premium, in bps of the BCH (default 100)
//! - `MM_OPTION_MAX_SATS`  most BCH the options of each kind are about, on offer and sold (default 100000000)
//! - `MM_POLL_SECONDS`     funding check interval (default 5)
//! - `MM_REQUOTE_SECONDS`  quote refresh interval (default 30)

use optn_core::address::Network;
use optn_core::crypto::Key;
use optn_core::premium::USUAL_VOLATILITY;
use optn_core::tokens::dollar_tokens;
use optn_mm::http::Endpoint;
use optn_mm::keeper::dollar_oracle;
use optn_mm::writer::Shelf;
use optn_mm::{Bot, Config};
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

/// The options to keep on offer, if any.
fn shelf(network: Network) -> Result<Option<Shelf>, String> {
    let days = env_or("MM_OPTION_DAYS", "");
    let days = days.split(',').map(str::trim).filter(|day| !day.is_empty());
    let days: Result<Vec<i64>, _> = days.map(str::parse).collect();
    let shelf = Shelf {
        days: days.map_err(|_| "MM_OPTION_DAYS is a list of numbers, such as 1,7,30")?,
        satoshis: env_num("MM_OPTION_SATS", 1_000_000)?,
        lots: env_num("MM_OPTION_LOTS", 5)?,
        prices: env_num("MM_OPTION_PRICES", 3)?,
        volatility: env_num("MM_OPTION_VOLATILITY", USUAL_VOLATILITY)?,
        margin_bps: env_num("MM_OPTION_MARGIN_BPS", 100)?,
        most_satoshis: env_num("MM_OPTION_MAX_SATS", 100_000_000)?,
    };
    if shelf.days.is_empty() {
        return Ok(None);
    }
    if dollar_tokens(network).is_empty() {
        return Err("MM_OPTION_DAYS: there is no dollar token for options on this network".into());
    }
    shelf.validate().map_err(|e| format!("MM_OPTION: {e}"))?;
    Ok(Some(shelf))
}

fn load_key() -> Result<Key, String> {
    let path = std::env::var("MM_WIF_FILE").map_err(|_| "MM_WIF_FILE is required".to_string())?;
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
    let lots = env_num("MM_LOTS", 1u32)?;
    let config = Config {
        series: env_or("MM_SERIES", "USD-HEDGE-1D,USD-LONG_2X-1D")
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        lots,
        mid_bps: env_num("MM_MID_BPS", 0i32)?,
        half_spread_bps: env_num("MM_HALF_SPREAD_BPS", 25i32)?,
        take_lots: env_num("MM_TAKE_LOTS", lots)?,
        max_fee_bps: env_num("MM_MAX_FEE_BPS", 100u32)?,
        settle_margin_bps: match env_or("MM_SETTLE_MARGIN_BPS", "50").as_str() {
            "none" => None,
            _ => Some(env_num("MM_SETTLE_MARGIN_BPS", 50u32)?),
        },
        settle_daily_satoshis: env_num("MM_SETTLE_DAILY_SATS", 100_000_000i64)?,
        shelf: shelf(network)?,
        network,
    };
    if config.lots == 0 || config.half_spread_bps < 0 {
        return Err("MM_LOTS must be at least 1 and MM_HALF_SPREAD_BPS not negative".into());
    }
    let api = Endpoint::parse(&env_or("OPTN_API_URL", "http://127.0.0.1:8080"))
        .map_err(|e| e.to_string())?;
    let mut bot = Bot::new(api, load_key()?, config);
    let dollar = dollar_oracle();

    match command.as_str() {
        "address" => {
            println!("address {}", bot.address);
            println!("pubkey  {}", bot.key.public_key_hex());
            Ok(())
        }
        "once" => {
            print_log(bot.handle_funding(now_ms() / 1000));
            print_log(bot.refresh_quotes(now_ms()));
            print_log(bot.take_offers(now_ms() / 1000));
            print_log(bot.settle_options(&dollar, now_ms() / 1000));
            print_log(bot.write_options(&dollar, now_ms() / 1000));
            Ok(())
        }
        "run" => {
            let poll = Duration::from_secs(env_num("MM_POLL_SECONDS", 5u64)?.max(1));
            let requote = Duration::from_secs(env_num("MM_REQUOTE_SECONDS", 30u64)?.max(1));
            println!(
                "optn-mm quoting {:?} from {}",
                bot.config.series, bot.address
            );
            let mut last_quote: Option<Instant> = None;
            loop {
                print_log(bot.handle_funding(now_ms() / 1000));
                if last_quote.is_none_or(|t| t.elapsed() >= requote) {
                    print_log(bot.refresh_quotes(now_ms()));
                    print_log(bot.take_offers(now_ms() / 1000));
                    print_log(bot.settle_options(&dollar, now_ms() / 1000));
                    print_log(bot.write_options(&dollar, now_ms() / 1000));
                    last_quote = Some(Instant::now());
                }
                std::thread::sleep(poll);
            }
        }
        other => Err(format!("unknown command {other} (address | once | run)")),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("optn-mm: {e}");
        std::process::exit(1);
    }
}
