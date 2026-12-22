//! `optn-server settle`: pays a contract out without the OPTN server. All it
//! needs is the contract, an Electrum server and an oracle relay.

use crate::app::App;
use crate::config::Config;
use crate::store::Store;
use optn_core::types::{Contract, ContractStatus};
use optn_core::{bail, Error, Result};
use serde_json::{json, Value};
use std::process::ExitCode;

pub const USAGE: &str = "\
Usage: optn-server settle <contract.json> [--broadcast]
                          [--electrum host:port[:tcp|:tls],...] [--relay https://oracle.relay]

Settles an OPTN Hedge contract without the OPTN server. <contract.json> is what
GET /api/v1/contracts/<address> returns. Without --broadcast it only reports
what it found.";

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    file: String,
    broadcast: bool,
    electrum: Option<String>,
    relay: Option<String>,
}

impl Options {
    fn parse(arguments: &[String]) -> Result<Options> {
        let mut options = Options::default();
        let mut arguments = arguments.iter();
        while let Some(argument) = arguments.next() {
            let mut value = || -> Result<Option<String>> {
                match arguments.next() {
                    Some(value) => Ok(Some(value.clone())),
                    None => bail!("{argument} needs a value.\n\n{USAGE}"),
                }
            };
            match argument.as_str() {
                "--broadcast" => options.broadcast = true,
                "--electrum" => options.electrum = value()?,
                "--relay" => options.relay = value()?,
                file if options.file.is_empty() && !file.starts_with('-') => {
                    options.file = file.to_string();
                }
                "--help" | "-h" => bail!("{USAGE}"),
                other => bail!("Unexpected argument {other}.\n\n{USAGE}"),
            }
        }
        if options.file.is_empty() {
            bail!("{USAGE}");
        }
        Ok(options)
    }
}

/// The contract as it was before anything happened to it, so that nothing in
/// the file about its funding or settlement is taken on trust.
fn read_contract(text: &str, now_ms: i64) -> Result<Contract> {
    let unreadable = |error| Error::new(format!("The contract file is not readable: {error}"));
    let mut json: Value = serde_json::from_str(text).map_err(unreadable)?;
    if let Some(contract) = json.get_mut("contract") {
        json = contract.take();
    }
    let contract: Contract = serde_json::from_value(json).map_err(unreadable)?;
    Ok(Contract {
        status: ContractStatus::AwaitingFunding,
        created_at: now_ms,
        // The funding transaction paid them; the payout does not depend on them.
        dev_fee_outputs: Vec::new(),
        funding_tx_id: None,
        funding_output_index: None,
        funding_satoshis: None,
        funding_verified_at_ms: None,
        funding_height: None,
        funding_issue: None,
        settlement_scan_sequence: None,
        settlement_evaluation: None,
        settlement_tx_id: None,
        settlement_type: None,
        settlement_error: None,
        settled_at_ms: None,
        earlier_settlements: None,
        funding_session: None,
        mutual_close: None,
        ..contract
    })
}

/// The settings follow from the contract and the command line only.
fn config(options: &Options, contract: &Contract) -> Result<Config> {
    let on_chipnet = contract.contract_address.starts_with("bchtest:");
    Config::from_settings(|name| match name {
        "BCH_NETWORK" => Some(if on_chipnet { "chipnet" } else { "mainnet" }.to_string()),
        "ELECTRUM_SERVERS" => options.electrum.clone(),
        "FALLBACK_ORACLE_RELAY_URL" => options.relay.clone(),
        "SETTLEMENT_AUTO_BROADCAST" => Some(options.broadcast.to_string()),
        _ => None,
    })
}

async fn settle(app: &App, contract: Contract) -> Result<Contract> {
    app.chain()?;
    let address = contract.contract_address.clone();
    app.store.save_contract(contract)?;
    let progress = |contract: &Contract| {
        let sequence = contract.settlement_scan_sequence.unwrap_or_default();
        eprintln!("Read price messages up to sequence {sequence}.");
    };
    app.check_until_caught_up(&address, progress).await
}

pub async fn run(arguments: &[String]) -> Result<ExitCode> {
    let options = Options::parse(arguments)?;
    let text = std::fs::read_to_string(&options.file)
        .map_err(|error| Error::new(format!("{}: {error}", options.file)))?;
    let contract = read_contract(&text, crate::app::now_ms())?;
    let app = App::new(config(&options, &contract)?, Store::in_memory()?)?;
    let result = settle(&app, contract).await?;
    let report = json!({
        "contractAddress": result.contract_address,
        "status": result.status,
        "fundingTxId": result.funding_tx_id,
        "fundingIssue": result.funding_issue,
        "settlement": result.settlement_evaluation,
        "settlementTxId": result.settlement_tx_id,
        "settlementType": result.settlement_type,
        "settlementError": result.settlement_error,
    });
    println!("{report:#}");
    Ok(match result.settlement_error {
        Some(_) => ExitCode::FAILURE,
        None => ExitCode::SUCCESS,
    })
}
