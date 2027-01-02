// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What OPTN Hedge computes, in one place: the AnyHedge contract and its
//! payouts, on-chain offers, options, settlement fees, series, signatures and
//! the checks a signer makes before it signs. The server, the market maker, the
//! command line tools and the web page all use this crate, so they cannot
//! disagree about an amount or a script.
//!
//! Nothing here reads a clock, a file or the network.

pub mod address;
pub mod anyhedge;
pub mod checks;
pub mod crypto;
pub mod delphi_hedge;
pub mod direct;
pub mod draft;
pub mod economy;
pub mod error;
pub mod fee_box;
pub mod fees;
pub mod funding;
pub mod market;
pub mod market_hedge;
pub mod mutual_close;
pub mod number;
pub mod offer;
pub mod offer_series;
pub mod option;
pub mod oracle;
pub mod premium;
pub mod proof;
pub mod script;
pub mod series;
pub mod solver;
pub mod spot;
pub mod terms;
pub mod tokens;
pub mod tx;
pub mod types;
pub mod wallet_connect;

pub use error::{Error, Result};

/// Amounts are computed in `i128`: no product of valid terms comes near its limit.
pub const SATS_PER_BCH: i128 = 100_000_000;
/// Smallest payout an AnyHedge contract makes, and the dust it carries.
pub const ANYHEDGE_DUST: i128 = 1_332;
