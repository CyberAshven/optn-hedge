//! Everything the server sends passes through here: fee amounts are public,
//! the addresses they go to are not.

use serde::Serialize;
use serde_json::Value;

/// The value as JSON without the addresses of fee outputs. A contract carries
/// its fees twice: as a list, and inside the contract data, which is JSON text.
pub fn to_public(value: &impl Serialize) -> Value {
    let mut json = serde_json::to_value(value).expect("API types are plain data");
    strip(&mut json);
    json
}

fn strip(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(strip),
        Value::Object(fields) => {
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
            &json!({"type": "contract_updated", "contract": contract, "list": [contract]}),
        );
        assert!(!sent.to_string().contains(secret));
        assert_eq!(sent["list"][0]["devFeeOutputs"][0]["satoshis"], "1332");
        let sent_data = sent["contract"]["contractDataJson"].as_str().unwrap();
        let sent_data: Value = serde_json::from_str(sent_data).unwrap();
        assert_eq!(sent_data["fees"][0]["satoshis"], "<bigint: 1332n>");
        assert_eq!(sent_data["address"], "bitcoincash:pcontract");
    }

    #[test]
    fn contract_data_that_is_not_json_is_left_out() {
        let sent = to_public(&json!({"contractDataJson": "bitcoincash:qsecret"}));
        assert_eq!(sent["contractDataJson"], "{}");
    }
}
