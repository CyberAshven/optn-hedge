// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The terms of a contract in as few bytes as it takes to find its coins and to
//! pay them out. The server keeps copies of them outside of its own data
//! (`docs/terms-copies.md`), for the day when that data is gone.

use crate::address::{locking_bytecode_to_address, Network};
use crate::anyhedge::{checked_redeem_script, Parameters};
use crate::crypto::sha256;
use crate::oracle::{parse_price_message, SignedPrice};
use crate::script::p2sh32_locking_bytecode;
use crate::types::Contract;
use crate::{bail, Error, Result};

/// The length of every copy, so that it says nothing about the contract. The
/// signed price takes 80 bytes of it, and the arguments have 238 at most.
pub const TERMS_BYTES: usize = 320;
const SIGNATURE_BYTES: usize = 64;
const MESSAGE_BYTES: usize = 16;

/// What has to be known of a contract besides its coin and the prices since its
/// start. Nobody has to trust whoever it comes from: the address is the hash of
/// the arguments, and the oracle signed the price.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terms {
    pub contract_address: String,
    pub parameters: Parameters,
    /// The price that the contract started on. The search for the one that
    /// settles it begins there.
    pub start: SignedPrice,
}

impl Terms {
    pub fn of(contract: &Contract) -> Result<Terms> {
        checked_redeem_script(contract)?;
        let terms = Terms {
            contract_address: contract.contract_address.clone(),
            parameters: Parameters::of(contract)?,
            start: SignedPrice {
                message_hex: contract.starting_oracle_message.clone(),
                signature_hex: contract.starting_oracle_signature.clone(),
            },
        };
        terms.check_start()?;
        Ok(terms)
    }

    fn check_start(&self) -> Result<()> {
        let oracle = hex::encode(self.parameters.oracle_public_key);
        if !self.start.is_signed_by(&oracle) {
            bail!("The starting price is not signed by the oracle of the contract.");
        }
        if parse_price_message(&self.start.message_hex)?.timestamp
            != self.parameters.start_timestamp
        {
            bail!("The contract did not start on this price.");
        }
        Ok(())
    }

    /// The signature and the message of the starting price, the arguments as the
    /// contract script has them, and zeros.
    pub fn to_bytes(&self) -> Result<[u8; TERMS_BYTES]> {
        let not_hex = |_| Error::new("The starting price is not hex.");
        let mut bytes = hex::decode(&self.start.signature_hex).map_err(not_hex)?;
        bytes.extend(hex::decode(&self.start.message_hex).map_err(not_hex)?);
        bytes.extend(self.parameters.arguments());
        bytes.resize(TERMS_BYTES.max(bytes.len()), 0);
        let too_long = |_| Error::new("The terms of the contract are too long for a copy.");
        bytes.try_into().map_err(too_long)
    }

    /// Reads what [`Terms::to_bytes`] wrote. Whether it is the contract that
    /// somebody looks for is for them to compare.
    pub fn from_bytes(bytes: &[u8; TERMS_BYTES], network: Network) -> Result<Terms> {
        let (signature, rest) = bytes.split_at(SIGNATURE_BYTES);
        let (message, arguments) = rest.split_at(MESSAGE_BYTES);
        let parameters = Parameters::from_arguments(arguments)?;
        let locking = p2sh32_locking_bytecode(&parameters.redeem_script());
        let terms = Terms {
            contract_address: locking_bytecode_to_address(network.prefix(), &locking)?,
            parameters,
            start: SignedPrice {
                message_hex: hex::encode(message),
                signature_hex: hex::encode(signature),
            },
        };
        terms.check_start()?;
        Ok(terms)
    }
}

/// The name under which the copies for an address are found. It does not show
/// the address, but whoever has that can work it out.
pub fn copy_tag(contract_address: &str) -> String {
    hex::encode(sha256(
        format!("optn-hedge/terms/1/tag:{contract_address}").as_bytes(),
    ))
}

/// The key with which everybody who has the address can open its copies.
pub fn copy_key(contract_address: &str) -> [u8; 32] {
    sha256(format!("optn-hedge/terms/1/key:{contract_address}").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anyhedge::tests::{funded_contract, key, START};
    use crate::oracle::tests::signed_price;
    use crate::types::Mode;

    #[test]
    fn a_copy_gives_back_all_that_a_payout_needs() {
        for mode in [Mode::Hedge, Mode::Long] {
            let contract = funded_contract(mode);
            let bytes = Terms::of(&contract).unwrap().to_bytes().unwrap();
            let read = Terms::from_bytes(&bytes, Network::Chipnet).unwrap();
            assert_eq!(read.contract_address, contract.contract_address);
            assert_eq!(read.parameters, Parameters::of(&contract).unwrap());
            assert_eq!(read.start.message_hex, contract.starting_oracle_message);
            assert_eq!(Ok(read), Terms::of(&contract));
        }
    }

    #[test]
    fn the_longest_terms_fit_into_a_copy() {
        let mut terms = Terms::of(&funded_contract(Mode::Long)).unwrap();
        let longest = i64::MAX;
        terms.parameters = Parameters {
            start_timestamp: longest,
            maturity_timestamp: longest,
            low_liquidation_price: longest,
            high_liquidation_price: longest,
            payout_sats: longest,
            nominal_units_x_sats: longest,
            sats_at_high: longest,
            short_locking_bytecode: p2sh32_locking_bytecode(b"short"),
            long_locking_bytecode: p2sh32_locking_bytecode(b"long"),
            ..terms.parameters
        };
        assert_eq!(terms.parameters.arguments().len(), 238);
        let bytes = terms.to_bytes().unwrap();
        let read = Parameters::from_arguments(&bytes[SIGNATURE_BYTES + MESSAGE_BYTES..]);
        assert_eq!(read, Ok(terms.parameters.clone()));
        // Two more bytes fill the copy, and a third one is too many.
        let mut longer = |bytes: usize| {
            terms.parameters.long_locking_bytecode = vec![7; 35 + bytes];
            terms.to_bytes().is_ok()
        };
        assert!(longer(2));
        assert!(!longer(3));
    }

    #[test]
    fn no_copy_is_made_of_a_record_that_contradicts_itself() {
        let changed = |change: &dyn Fn(&mut Contract)| {
            let mut contract = funded_contract(Mode::Hedge);
            change(&mut contract);
            Terms::of(&contract)
        };
        assert!(changed(&|_| {}).is_ok());
        assert!(changed(&|contract| contract.payout_sats += 1).is_err());
        assert!(changed(&|contract| contract.starting_oracle_signature = "00".repeat(64)).is_err());
        // Signed by the oracle, but not when the contract started.
        assert!(changed(&|contract| {
            let later = signed_price(&key(1), START + 1, 101, 40_000);
            contract.starting_oracle_message = later.message_hex;
            contract.starting_oracle_signature = later.signature_hex;
        })
        .is_err());
    }

    #[test]
    fn a_copy_that_somebody_changed_is_refused_or_belongs_to_another_address() {
        let contract = funded_contract(Mode::Long);
        let bytes = Terms::of(&contract).unwrap().to_bytes().unwrap();
        for place in 0..TERMS_BYTES {
            let mut changed = bytes;
            changed[place] ^= 1;
            if let Ok(terms) = Terms::from_bytes(&changed, Network::Chipnet) {
                assert_ne!(terms.contract_address, contract.contract_address, "{place}");
            }
        }
        for nothing in [[0; TERMS_BYTES], [0xff; TERMS_BYTES]] {
            assert!(Terms::from_bytes(&nothing, Network::Chipnet).is_err());
        }
    }

    /// Whoever wants to read copies without this code needs these to be right.
    #[test]
    fn names_and_keys_follow_from_the_address() {
        let address = "bchtest:pwqqqq";
        let expected = |what| sha256(format!("optn-hedge/terms/1/{what}:{address}").as_bytes());
        assert_eq!(copy_tag(address), hex::encode(expected("tag")));
        assert_eq!(copy_key(address), expected("key"));
        assert_ne!(copy_tag(address), copy_tag("bchtest:pwqqqr"));
    }
}
