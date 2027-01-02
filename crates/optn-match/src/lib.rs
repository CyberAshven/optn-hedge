// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Deterministic matching engine for OPTN Hedge premium series.
//!
//! An AnyHedge contract's start price is the oracle's signed price at
//! creation, so the only price two traders negotiate is the premium in
//! basis points. Orders for one series are collected during the oracle
//! window `[tick N, tick N+1)` and cleared together at one uniform premium
//! after oracle message N+1 is published. Every fill uses message N+1 as
//! its starting oracle message and becomes one separate two-party AnyHedge
//! contract.
//!
//! [`clear_batch`] is a pure function with no I/O: the same
//! [`BatchInput`], in any element order, always gives the same
//! [`BatchResult`], including `inputHash` and `resultHash`. The rules are
//! documented on [`clear_batch`]; the canonical encodings on
//! [`digest`].

pub mod digest;
pub mod engine;
pub mod types;
pub mod validate;

pub use digest::{cancel_signing_digest, order_signing_digest};
pub use engine::{clear_batch, EngineError};
pub use types::{
    BatchInput, BatchResult, Cancel, Fill, Order, Product, RejectReason, Rejection, Remaining,
    SeriesId, Side, Tenor,
};
