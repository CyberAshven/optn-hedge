// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! `optn-match` command line.
//!
//! - `optn-match clear`: read one `BatchInput` JSON from stdin, write the
//!   `BatchResult` JSON to stdout, exit 0. On any error write
//!   `{"error":"..."}` to stdout and exit 1.
//! - `optn-match order-digest`: read one order JSON from stdin (`seq`,
//!   `receivedAtMs` and `signature` may be present and are ignored) and
//!   write the lowercase hex signing digest followed by a newline.

use optn_match::{clear_batch, order_signing_digest, BatchInput, Order, Side};
use serde::Deserialize;
use std::io::{Read, Write};
use std::process::ExitCode;

/// Order fields accepted by `order-digest`; the unsigned fields are
/// optional and unused.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OrderDigestInput {
    id: String,
    series_id: String,
    side: Side,
    lots: u64,
    limit_premium_bps: i32,
    trader_pubkey: String,
    funding_outpoints: Vec<String>,
    #[serde(default, rename = "receivedAtMs")]
    _received_at_ms: Option<u64>,
    #[serde(default, rename = "seq")]
    _seq: Option<u64>,
    #[serde(default, rename = "signature")]
    _signature: Option<String>,
}

fn run(command: &str, stdin: &str) -> Result<String, String> {
    match command {
        "clear" => {
            let input: BatchInput =
                serde_json::from_str(stdin).map_err(|e| format!("invalid input: {e}"))?;
            let result = clear_batch(&input).map_err(|e| e.to_string())?;
            serde_json::to_string(&result).map_err(|e| e.to_string())
        }
        "order-digest" => {
            let o: OrderDigestInput =
                serde_json::from_str(stdin).map_err(|e| format!("invalid input: {e}"))?;
            let order = Order {
                id: o.id,
                series_id: o.series_id,
                side: o.side,
                lots: o.lots,
                limit_premium_bps: o.limit_premium_bps,
                trader_pubkey: o.trader_pubkey,
                received_at_ms: 0,
                seq: 0,
                funding_outpoints: o.funding_outpoints,
                signature: String::new(),
            };
            Ok(hex::encode(order_signing_digest(&order)))
        }
        other => Err(format!(
            "unknown command {other:?}; expected \"clear\" or \"order-digest\""
        )),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let outcome = if args.len() != 1 {
        Err("usage: optn-match <clear|order-digest> < input.json".to_string())
    } else {
        let mut stdin = String::new();
        match std::io::stdin().read_to_string(&mut stdin) {
            Ok(_) => run(&args[0], &stdin),
            Err(e) => Err(format!("cannot read stdin: {e}")),
        }
    };
    let (text, code) = match outcome {
        Ok(text) => (text, ExitCode::SUCCESS),
        Err(message) => (
            serde_json::json!({ "error": message }).to_string(),
            ExitCode::FAILURE,
        ),
    };
    let mut stdout = std::io::stdout().lock();
    if writeln!(stdout, "{text}").is_err() {
        return ExitCode::FAILURE;
    }
    code
}
