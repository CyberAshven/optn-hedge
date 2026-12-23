//! The market: for every end date, the best price somebody can sell or buy BCH
//! at by taking an offer of this order book. It is worked out from offers that
//! can be taken now and is only for looking at. No contract settles on it, and
//! none is liquidated by it. `docs/market.md` describes the numbers.

use crate::app::App;
use crate::records::{OptionStatus, OrderStatus, StoredOption};
use optn_core::address::Network;
use optn_core::market::{best, hedge_price, option_level, Deal, Level};
use optn_core::number::{self, to_fixed};
use optn_core::offer_series::OnchainOfferStatus;
use optn_core::option::OptionKind;
use optn_core::oracle::Oracle;
use optn_core::series::{
    list_series_ids, lots_to_nominal_units, parse_series_id, Product, SeriesId, Side,
};
use optn_core::tokens::{dollar_tokens, DollarToken};
use optn_core::types::PriceTick;
use optn_core::{bail, Result, SATS_PER_BCH};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;

/// A price counts when this much BCH can be had at it, so that dust does not make one.
pub const LEAST_SATOSHIS: i64 = 1_000_000;
const DAY: i64 = 86_400;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Market {
    /// On chipnet all of it is about test coins.
    pub network: Network,
    pub as_of_ms: i64,
    /// Dollars for one BCH outside of this order book.
    pub oracle: Option<PriceAt>,
    pub chainlink: Option<PriceAt>,
    /// The contract with an oracle: the signed price, less or plus the premium in the book.
    pub hedges: Vec<HedgeMarket>,
    /// The contract without one: what the offers say, and nothing else.
    pub options: Vec<OptionMarket>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceAt {
    #[serde(serialize_with = "number::serialize")]
    pub price: f64,
    pub at_ms: i64,
}

/// The best prices of one end date. A side that nobody offers is empty.
#[derive(Debug, PartialEq, Serialize)]
pub struct Book<T> {
    pub sell: Option<Quote<T>>,
    pub buy: Option<Quote<T>>,
    /// How much more it costs to buy than to sell brings in.
    #[serde(serialize_with = "number::option::serialize")]
    pub spread: Option<f64>,
    #[serde(serialize_with = "number::option::serialize")]
    pub middle: Option<f64>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Quote<T> {
    #[serde(serialize_with = "number::serialize")]
    pub price: f64,
    /// So much BCH is on offer at this price or a better one.
    #[serde(serialize_with = "number::text::serialize")]
    pub satoshis: i64,
    #[serde(flatten)]
    pub offer: T,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HedgeMarket {
    pub series_id: String,
    pub unit_code: String,
    pub days: u32,
    /// Why no such contract can start now. Then there are no prices either.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<String>,
    #[serde(flatten)]
    pub book: Book<HedgeOffer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<LastMatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    /// An order waits for the next round.
    Auction,
    /// An offer on the chain, which one signature takes.
    Offers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HedgeOffer {
    /// What the side that sells BCH pays the other one, in hundredths of a percent.
    pub premium_bps: i32,
    pub place: Place,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastMatch {
    pub premium_bps: i32,
    pub at_ms: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionMarket {
    /// The token its dollars are in.
    pub category: String,
    /// The day these options end, from 0:00 UTC on, in unix seconds.
    pub day: i64,
    #[serde(flatten)]
    pub book: Book<OptionOffer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<LastSale>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionOffer {
    /// Dollars for one BCH when the right is used. The premium comes on top.
    #[serde(serialize_with = "number::serialize")]
    pub strike: f64,
    /// The premium as a part of the BCH the right is for, in hundredths of a percent.
    pub premium_bps: i64,
    pub expiry: i64,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastSale {
    pub kind: OptionKind,
    #[serde(serialize_with = "number::serialize")]
    pub price: f64,
    pub at_ms: i64,
}

impl<T> Book<T> {
    /// `unit` is how many of the smallest units one unit of the currency has.
    fn new(offers: Vec<(Deal, Level, T)>, unit: f64) -> Book<T> {
        let is_sell = |(deal, ..): &(Deal, Level, T)| *deal == Deal::Sell;
        let (sells, buys): (Vec<_>, Vec<_>) = offers.into_iter().partition(is_sell);
        let side = |deal, offers: Vec<(Deal, Level, T)>| {
            let offers = offers.into_iter().map(|(_, level, offer)| (level, offer));
            best(deal, offers.collect(), LEAST_SATOSHIS)
        };
        let (sell, buy) = (side(Deal::Sell, sells), side(Deal::Buy, buys));
        let both = sell.as_ref().zip(buy.as_ref());
        let of_both = |work: fn(f64, f64) -> f64| {
            let price = both.map(|((sell, _), (buy, _))| work(sell.price as f64, buy.price as f64));
            price.map(|price| to_fixed(price / unit, 6))
        };
        let (spread, middle) = (
            of_both(|sell, buy| buy - sell),
            of_both(|sell, buy| (buy + sell) / 2.0),
        );
        let quote = |(level, offer): (Level, T)| Quote {
            price: level.price as f64 / unit,
            satoshis: level.satoshis,
            offer,
        };
        Book {
            sell: sell.map(quote),
            buy: buy.map(quote),
            spread,
            middle,
        }
    }
}

fn price_of(tick: &PriceTick) -> PriceAt {
    PriceAt {
        price: tick.human_price,
        at_ms: tick.message_timestamp * 1_000,
    }
}

/// Who takes an offer of the long side sells BCH, and the other way round.
fn deal_with(side: Side) -> Deal {
    match side {
        Side::Long => Deal::Sell,
        Side::Short => Deal::Buy,
    }
}

impl App {
    pub fn market(&self) -> Market {
        let now = self.now_ms();
        let usd = self.prices.oracle_for_unit("USD").ok();
        let oracle = usd.and_then(|oracle| self.prices.tick(&oracle.public_key));
        let chainlink = self.guard.reference(now);
        let series = list_series_ids(&self.config.series_units);
        let series = series.iter().filter_map(|id| parse_series_id(id).ok());
        let hedges = series.filter(|series| series.product() == Product::Hedge);
        let tokens = dollar_tokens(self.config.network).iter();
        Market {
            network: self.config.network,
            as_of_ms: now,
            oracle: oracle.as_ref().map(price_of),
            chainlink: chainlink.map(|(price, at_ms)| PriceAt { price, at_ms }),
            hedges: hedges.filter_map(|s| self.hedge_market(&s).ok()).collect(),
            options: tokens.flat_map(|t| self.option_markets(t)).collect(),
        }
    }

    /// The signed price a contract could start at now.
    fn price_now(&self, oracle: &Oracle) -> Result<PriceTick> {
        let unit = &oracle.unit_code;
        let Some(tick) = self.prices.tick(&oracle.public_key) else {
            bail!("there is no signed {unit} price");
        };
        self.check_age(oracle, &tick)?;
        self.guard.check(unit, tick.human_price, self.now_ms())?;
        Ok(tick)
    }

    fn hedge_market(&self, series: &SeriesId) -> Result<HedgeMarket> {
        let id = series.to_string();
        let oracle = self.series_oracle(series.oracle())?;
        let start = self.price_now(oracle);
        let offers = start.as_ref().map_or(Vec::new(), |tick| {
            let price = tick.price_value;
            let lot = lots_to_nominal_units(1, oracle.attestation_scaling);
            let for_lots = |lots: i64| {
                let satoshis =
                    i128::from(lots) * i128::from(lot) * SATS_PER_BCH / i128::from(price);
                i64::try_from(satoshis).unwrap_or(i64::MAX)
            };
            let found = self.hedge_offers(&id).into_iter();
            let found = found.filter_map(|(side, lots, offer)| {
                let deal = deal_with(side);
                let price = hedge_price(deal, price, offer.premium_bps)?;
                let satoshis = for_lots(lots);
                Some((deal, Level { price, satoshis }, offer))
            });
            found.collect()
        });
        let state = self.store.series_state(&id);
        let last = state.and_then(|state| {
            Some(LastMatch {
                premium_bps: state.previous_clearing_premium_bps?,
                at_ms: state.last_cleared_at_ms?,
            })
        });
        Ok(HedgeMarket {
            unit_code: series.oracle().to_string(),
            days: series.tenor().days(),
            paused: start.err().map(|reason| reason.to_string()),
            book: Book::new(offers, oracle.attestation_scaling as f64),
            last,
            series_id: id,
        })
    }

    /// Lots that somebody waits to trade in a series.
    fn hedge_offers(&self, series_id: &str) -> Vec<(Side, i64, HedgeOffer)> {
        let orders = self.store.orders();
        let orders = orders
            .iter()
            .filter(|order| order.status == OrderStatus::Open && order.series_id == series_id);
        let orders = orders.map(|order| {
            let offer = HedgeOffer {
                premium_bps: order.limit_premium_bps,
                place: Place::Auction,
            };
            (order.side, order.remaining_lots, offer)
        });
        let offers = self.store.offers();
        let offers = offers.iter().filter(|stored| {
            stored.offer.status == OnchainOfferStatus::Open
                && stored.offer.series_id == series_id
                && self.can_be_taken_now(stored)
        });
        let offers = offers.map(|stored| {
            let terms = &stored.offer.terms;
            let offer = HedgeOffer {
                premium_bps: terms.limit_premium_bps as i32,
                place: Place::Offers,
            };
            (terms.side, terms.lots, offer)
        });
        // At the same price, what one signature takes comes first.
        offers.chain(orders).collect()
    }

    fn option_markets(&self, token: &DollarToken) -> Vec<OptionMarket> {
        let now = self.now_seconds();
        let unit = 10f64.powi(token.decimals as i32);
        let mut days: BTreeMap<i64, (Vec<_>, Option<LastSale>)> = BTreeMap::new();
        for stored in self.store.options() {
            let Some((deal, level, offer)) = read_option(&stored, token, unit) else {
                continue;
            };
            let StoredOption {
                option,
                bought_at_ms,
                ..
            } = &*stored;
            let is_on_offer = option.status == OptionStatus::Open
                && stored.absent.is_none()
                && option.terms.offer_end > now;
            let sold_at = bought_at_ms
                .filter(|_| option.terms.expiry > now && level.satoshis >= LEAST_SATOSHIS);
            if !is_on_offer && sold_at.is_none() {
                continue;
            }
            let day = offer.expiry - offer.expiry.rem_euclid(DAY);
            let (offers, last) = days.entry(day).or_default();
            if is_on_offer {
                offers.push((deal, level, offer));
            } else if let Some(at_ms) = sold_at {
                if last.as_ref().is_none_or(|last| last.at_ms < at_ms) {
                    *last = Some(LastSale {
                        kind: option.kind,
                        price: level.price as f64 / unit,
                        at_ms,
                    });
                }
            }
        }
        let days = days.into_iter().map(|(day, (offers, last))| OptionMarket {
            category: token.category.to_string(),
            day,
            book: Book::new(offers, unit),
            last,
        });
        days.collect()
    }
}

/// What an option of this token says about the price. `None` when it is about another token.
fn read_option(
    stored: &Arc<StoredOption>,
    token: &DollarToken,
    unit: f64,
) -> Option<(Deal, Level, OptionOffer)> {
    let option = &stored.option;
    let (terms, held) = (&option.terms, &option.coin.assets);
    let dollars = terms.strike.token.as_ref().or(held.token.as_ref())?;
    if dollars.category != token.category {
        return None;
    }
    let (deal, level) = option_level(terms, held)?;
    let bch = level.satoshis as f64 / SATS_PER_BCH as f64;
    let satoshis = i128::from(level.satoshis);
    let premium = i128::from(terms.premium_satoshis) * 10_000;
    let offer = OptionOffer {
        strike: to_fixed(dollars.amount as f64 / unit / bch, token.decimals as usize),
        premium_bps: ((premium + satoshis - 1) / satoshis) as i64,
        expiry: terms.expiry,
    };
    Some((deal, level, offer))
}

#[cfg(test)]
#[path = "market_tests.rs"]
mod tests;
