// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Everything the server sends passes through here. Fee amounts are public, the
//! addresses they go to are not. That a side signed is public, its signature is
//! not: the other side could complete the transaction with it at any later time,
//! once the price suits it.

use serde_json::Value;

/// What one side signed. `signed`, `shortSigned` and `longSigned` say that it did.
const SIGNATURES: [&str; 3] = [
    "signedTransactionHex",
    "shortSignatureHex",
    "longSignatureHex",
];

/// The value without signatures of one side and without the addresses of fee
/// outputs. A contract carries its fees twice: as a list, and inside the
/// contract data, which is JSON text.
pub fn to_public(mut json: Value) -> Value {
    strip(&mut json);
    json
}

fn strip(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(strip),
        Value::Object(fields) => {
            fields.retain(|name, _| !SIGNATURES.contains(&name.as_str()));
            for (name, field) in fields {
                match (name.as_str(), &mut *field) {
                    ("devFeeOutputs", fees) => strip_fees(fees),
                    ("contractDataJson", Value::String(text)) => *text = strip_contract_data(text),
                    _ => strip(field),
                }
            }
        }
        _ => {}
    }
}

fn strip_fees(fees: &mut Value) {
    for fee in fees.as_array_mut().into_iter().flatten() {
        if let Some(fields) = fee.as_object_mut() {
            fields.remove("address");
        }
    }
}

fn strip_contract_data(text: &str) -> String {
    // Text that is not the expected JSON is not sent at all.
    let Ok(mut data) = serde_json::from_str::<Value>(text) else {
        return "{}".into();
    };
    if let Some(fees) = data.get_mut("fees") {
        strip_fees(fees);
    }
    data.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fee_addresses_never_leave_the_server() {
        let secret = "bitcoincash:qsecret";
        let data = json!({"address": "bitcoincash:pcontract", "fees": [{"name": "Fee", "address": secret, "satoshis": "<bigint: 1332n>"}]});
        let contract = json!({
            "contractAddress": "bitcoincash:pcontract",
            "devFeeOutputs": [{"id": "fee-1", "address": secret, "satoshis": "1332"}],
            "contractDataJson": data.to_string(),
        });
        let sent = to_public(
            json!({"type": "contract_updated", "contract": contract, "list": [contract]}),
        );
        assert!(!sent.to_string().contains(secret));
        assert_eq!(sent["list"][0]["devFeeOutputs"][0]["satoshis"], "1332");
        let sent_data = sent["contract"]["contractDataJson"].as_str().unwrap();
        let sent_data: Value = serde_json::from_str(sent_data).unwrap();
        assert_eq!(sent_data["fees"][0]["satoshis"], "<bigint: 1332n>");
        assert_eq!(sent_data["address"], "bitcoincash:pcontract");
    }

    #[test]
    fn signatures_of_one_side_never_leave_the_server() {
        let secret = "5ec2e7";
        let contract = json!({
            "fundingSession": {
                "short": {"signed": true, "signedTransactionHex": secret},
                "unsignedTransactionHex": "02",
            },
            "mutualClose": {"shortSigned": true, "shortSignatureHex": secret, "longSignatureHex": secret},
        });
        let sent = to_public(json!({"contracts": [contract]}));
        assert!(!sent.to_string().contains(secret));
        let sent = &sent["contracts"][0];
        assert_eq!(sent["fundingSession"]["short"], json!({"signed": true}));
        assert_eq!(sent["fundingSession"]["unsignedTransactionHex"], "02");
        assert_eq!(sent["mutualClose"], json!({"shortSigned": true}));
    }

    #[test]
    fn contract_data_that_is_not_json_is_left_out() {
        let sent = to_public(json!({"contractDataJson": "bitcoincash:qsecret"}));
        assert_eq!(sent["contractDataJson"], "{}");
    }
}
