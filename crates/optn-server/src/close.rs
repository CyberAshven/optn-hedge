// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Mutual early close: one side proposes terms and signs, the other signs the
//! same transaction, and the server sends it. The server only builds the two
//! standard closes, and both pay the contract's own payout addresses.

use crate::app::App;
use crate::watcher::settled;
use optn_core::mutual_close::{plan_mutual_close, ClosePlan};
use optn_core::oracle::MAX_SIGNED_PRICE_AGE_SECONDS;
use optn_core::types::{
    Contract, ContractStatus, MutualClose, MutualCloseKind, PerSide, SessionStatus, SettlementType,
    Side,
};
use optn_core::{bail, number, Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutualCloseRequest {
    pub side: Side,
    /// Set to propose terms; left out to sign the open proposal.
    pub kind: Option<MutualCloseKind>,
    /// For an early maturation. Default: what [`App::closing_price`] says.
    #[serde(default, with = "number::option_text")]
    pub settlement_price: Option<i64>,
    /// A 65-byte Schnorr signature over the close, in hex ...
    pub signature_hex: Option<String>,
    /// ... or the transaction as the wallet signed it.
    pub signed_transaction_hex: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PriceSource {
    Oracle,
    Chainlink,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosePreview {
    kind: MutualCloseKind,
    #[serde(with = "number::option_text", skip_serializing_if = "Option::is_none")]
    settlement_price: Option<i64>,
    /// Whose price that is, when the request names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    settlement_price_from: Option<PriceSource>,
    #[serde(with = "number::text")]
    short_payout_satoshis: i64,
    #[serde(with = "number::text")]
    long_payout_satoshis: i64,
    unsigned_transaction_hex: String,
    wallet_connect_requests: PerSide<String>,
}

fn signature_from(
    plan: &ClosePlan,
    contract: &Contract,
    request: &MutualCloseRequest,
) -> Result<Vec<u8>> {
    let public_key = contract.public_key(request.side);
    if let Some(signed) = &request.signed_transaction_hex {
        return plan.signature_from_wallet(signed.trim(), public_key);
    }
    let Some(signature) = &request.signature_hex else {
        bail!("Provide signatureHex or signedTransactionHex.");
    };
    let signature =
        hex::decode(signature.trim()).map_err(|_| Error::new("signatureHex must be hex."))?;
    if !plan.is_signed_by(&signature, public_key) {
        bail!(
            "Signature does not sign this close transaction with the {} key.",
            request.side.as_str()
        );
    }
    Ok(signature)
}

impl App {
    fn closable(&self, address: &str) -> Result<Contract> {
        let contract = self.contract(address)?;
        match contract.status {
            ContractStatus::Funded | ContractStatus::SettlementReady => Ok(contract),
            status => bail!(
                "Contract is {}; only a funded contract can be closed early.",
                status.as_str()
            ),
        }
    }

    /// What an early close goes by when nobody names a price: the newest price of the oracle.
    /// When that is so old that no wallet page would sign it any more, it is Chainlink's price,
    /// which exists for dollars only.
    async fn closing_price(&self, contract: &Contract) -> Result<(i64, PriceSource)> {
        let oracle = self.prices.oracle(&contract.oracle_public_key)?;
        let newest = self.prices.latest_tick(oracle).await.ok();
        let oldest = self.now_seconds() - MAX_SIGNED_PRICE_AGE_SECONDS;
        if let Some(tick) = newest.filter(|tick| tick.message_timestamp >= oldest) {
            return Ok((tick.price_value, PriceSource::Oracle));
        }
        let is_usd = oracle.unit_code == "USD";
        let Some(reference) = self.guard.reference(self.now_ms()).filter(|_| is_usd) else {
            bail!("The oracle has signed no price in the last ten minutes, and there is no other one to go by. Name a settlementPrice, or propose a refund.");
        };
        let price = reference.price * oracle.attestation_scaling as f64;
        Ok((price.round() as i64, PriceSource::Chainlink))
    }

    /// The close, and whose price it goes by when the request names none.
    async fn plan_close(
        &self,
        contract: &Contract,
        kind: MutualCloseKind,
        price: Option<i64>,
    ) -> Result<(ClosePlan, Option<PriceSource>)> {
        let (price, source) = match (kind, price) {
            (MutualCloseKind::Refund, _) => (None, None),
            (_, Some(price)) if price <= 0 => {
                bail!("settlementPrice must be a positive integer in oracle units.")
            }
            (_, Some(price)) => (Some(price), None),
            (_, None) => {
                let (price, source) = self.closing_price(contract).await?;
                // Beyond its limits the contract pays the same as at the limit.
                let price = price
                    .min(contract.high_liquidation_price)
                    .max(contract.low_liquidation_price);
                (Some(price), Some(source))
            }
        };
        Ok((plan_mutual_close(contract, kind, price)?, source))
    }

    /// Terms and transaction of a close. Nothing is stored.
    pub async fn preview_close(
        &self,
        address: &str,
        kind: MutualCloseKind,
        price: Option<i64>,
    ) -> Result<ClosePreview> {
        let contract = self.closable(address)?;
        let (plan, source) = self.plan_close(&contract, kind, price).await?;
        Ok(ClosePreview {
            kind,
            settlement_price: plan.settlement_price,
            settlement_price_from: source,
            short_payout_satoshis: plan.payouts.short as i64,
            long_payout_satoshis: plan.payouts.long as i64,
            unsigned_transaction_hex: plan.unsigned_hex(),
            wallet_connect_requests: plan.wallet_requests,
        })
    }

    /// Proposes a close, or signs the open proposal. With both signatures the
    /// close is sent.
    pub async fn submit_close(
        &self,
        address: &str,
        request: MutualCloseRequest,
    ) -> Result<Contract> {
        let _lock = self.locks.lock(address.trim()).await;
        let contract = self.closable(address)?;
        let now = self.now_ms();
        let open = contract.mutual_close.clone().filter(|close| {
            close.status == SessionStatus::CollectingSignatures && close.expires_at_ms > now
        });
        let (mut close, plan) = match (request.kind, open) {
            (Some(_), Some(open))
                if match request.side {
                    Side::Short => open.long_signed,
                    Side::Long => open.short_signed,
                } =>
            {
                bail!("The counterparty already signed a proposal; sign theirs (omit kind) or wait until it expires.")
            }
            (Some(kind), _) => {
                let (plan, _) = self
                    .plan_close(&contract, kind, request.settlement_price)
                    .await?;
                let close = MutualClose {
                    status: SessionStatus::CollectingSignatures,
                    kind,
                    settlement_price: plan.settlement_price,
                    short_payout_satoshis: plan.payouts.short as i64,
                    long_payout_satoshis: plan.payouts.long as i64,
                    unsigned_transaction_hex: plan.unsigned_hex(),
                    wallet_connect_requests: plan.wallet_requests.clone(),
                    proposed_by: request.side,
                    proposed_at_ms: now,
                    expires_at_ms: now + self.config.mutual_close_window_ms,
                    short_signed: false,
                    long_signed: false,
                    short_signature_hex: None,
                    long_signature_hex: None,
                    tx_id: None,
                    error: None,
                };
                (close, plan)
            }
            (None, None) => bail!("There is no open close proposal to sign."),
            (None, Some(open)) => {
                let plan = plan_mutual_close(&contract, open.kind, open.settlement_price)?;
                if plan.unsigned_hex() != open.unsigned_transaction_hex {
                    bail!("Stored proposal no longer matches the contract; propose again.");
                }
                (open, plan)
            }
        };

        let signature = hex::encode(signature_from(&plan, &contract, &request)?);
        match request.side {
            Side::Short => {
                close.short_signed = true;
                close.short_signature_hex = Some(signature);
            }
            Side::Long => {
                close.long_signed = true;
                close.long_signature_hex = Some(signature);
            }
        }
        let (Some(short), Some(long)) = (&close.short_signature_hex, &close.long_signature_hex)
        else {
            return self.update_contract(Contract {
                mutual_close: Some(close),
                ..contract
            });
        };
        let bytes = |signature: &str| hex::decode(signature).unwrap_or_default();
        let transaction = plan.assemble(&contract, &bytes(short), &bytes(long))?;
        match self.chain()?.broadcast(&transaction).await {
            Ok(txid) => {
                close.status = SessionStatus::Broadcast;
                close.tx_id = Some(txid.clone());
                close.error = None;
                let contract = Contract {
                    mutual_close: Some(close),
                    ..contract
                };
                self.update_contract(settled(contract, txid, SettlementType::Mutual, now))
            }
            Err(error) => {
                // The proposal stays open: the next try may go through.
                let message = format!("Broadcast failed: {error}");
                close.error = Some(message.clone());
                self.update_contract(Contract {
                    mutual_close: Some(close),
                    ..contract
                })?;
                Err(Error::new(message))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Trader, World, WEEK};
    use optn_core::tx::Transaction;

    const WINDOW_MS: i64 = 1_800_000;
    const EARLY: Option<MutualCloseKind> = Some(MutualCloseKind::EarlyMaturation);

    /// A request signed over the terms it names.
    fn signed_close(
        contract: &Contract,
        side: Side,
        signer: &Trader,
        kind: Option<MutualCloseKind>,
        price: Option<i64>,
    ) -> MutualCloseRequest {
        let terms = kind.unwrap_or(MutualCloseKind::EarlyMaturation);
        let plan = plan_mutual_close(contract, terms, price).unwrap();
        MutualCloseRequest {
            side,
            kind,
            settlement_price: price,
            signature_hex: Some(hex::encode(plan.sign(&signer.key).unwrap())),
            signed_transaction_hex: None,
        }
    }

    fn signed_by_wallet(side: Side, signed_transaction_hex: String) -> MutualCloseRequest {
        MutualCloseRequest {
            side,
            kind: None,
            settlement_price: None,
            signature_hex: None,
            signed_transaction_hex: Some(signed_transaction_hex),
        }
    }

    struct Setup {
        world: World,
        contract: Contract,
    }

    impl Setup {
        async fn new() -> Setup {
            let world = World::new(&[]);
            let contract = world.funded_contract(WEEK).await;
            Setup { world, contract }
        }

        async fn submit(&self, request: MutualCloseRequest) -> Result<Contract> {
            let address = &self.contract.contract_address;
            self.world.app.submit_close(address, request).await
        }

        /// One side proposes to settle at a price, with its signature.
        async fn propose(&self, side: Side, price: i64) -> Result<Contract> {
            let signer = match side {
                Side::Short => &self.world.short,
                Side::Long => &self.world.long,
            };
            let request = signed_close(&self.contract, side, signer, EARLY, Some(price));
            self.submit(request).await
        }

        async fn refusal(&self, request: MutualCloseRequest) -> String {
            self.submit(request).await.unwrap_err().to_string()
        }
    }

    #[tokio::test]
    async fn both_signatures_close_the_contract_at_the_agreed_price() {
        let setup = Setup::new().await;
        let world = &setup.world;
        let proposed = setup.propose(Side::Short, 41_000).await.unwrap();
        assert_eq!(proposed.status, ContractStatus::Funded);
        let close = proposed.mutual_close.clone().unwrap();
        assert_eq!((close.short_signed, close.long_signed), (true, false));
        assert_eq!(close.settlement_price, Some(41_000));
        assert_eq!(close.expires_at_ms, world.now() + WINDOW_MS);
        assert!(world.chain.ledger().sent.is_empty());

        // The other side signs in its wallet.
        let signed = world.long.approve(&close.wallet_connect_requests.long);
        let closed = setup.submit(signed_by_wallet(Side::Long, signed)).await;
        let closed = closed.unwrap();
        assert_eq!(closed.status, ContractStatus::Settled);
        assert_eq!(closed.settlement_type, Some(SettlementType::Mutual));
        let sent = world.chain.ledger().sent[0].txid();
        assert_eq!(closed.settlement_tx_id, Some(sent));
        let balance = |trader: &Trader| world.chain.balance(&trader.address());
        assert_eq!(balance(&world.short), close.short_payout_satoshis);
        assert_eq!(balance(&world.long), close.long_payout_satoshis);
        // 400 of 410 dollars.
        assert!((97_560_000..97_562_000).contains(&close.short_payout_satoshis));
        let refused = setup.propose(Side::Short, 41_000).await.unwrap_err();
        assert!(refused.to_string().contains("Contract is settled"));
    }

    #[tokio::test]
    async fn chainlink_names_the_price_when_the_oracle_is_silent() {
        let world = World::new(&[("CHAINLINK_BSC_RPC_URLS", "https://node")]);
        world.chainlink_reports(400).await;
        let contract = world.funded_contract(WEEK).await;
        let setup = Setup { world, contract };
        let (world, address) = (&setup.world, &setup.contract.contract_address);
        let kind = MutualCloseKind::EarlyMaturation;
        let preview = async |price| {
            let preview = world.app.preview_close(address, kind, price).await;
            preview.map(|preview| (preview.settlement_price, preview.settlement_price_from))
        };
        let said_at = world.next_price(40_500).message.timestamp;
        world.set_clock((said_at + 600) * 1_000);
        world.chainlink_reports(410).await;
        let by_oracle = (Some(40_500), Some(PriceSource::Oracle));
        assert_eq!(preview(None).await, Ok(by_oracle));
        world.set_clock((said_at + 601) * 1_000);
        let by_chainlink = (Some(41_000), Some(PriceSource::Chainlink));
        assert_eq!(preview(None).await, Ok(by_chainlink));
        // Whoever names a price gets that one.
        assert_eq!(preview(Some(39_000)).await, Ok((Some(39_000), None)));

        // Both sides sign it like any other price.
        let (contract, short) = (&setup.contract, &world.short);
        let mut proposal = signed_close(contract, Side::Short, short, EARLY, Some(41_000));
        proposal.settlement_price = None;
        let proposed = setup.submit(proposal).await.unwrap();
        assert_eq!(
            proposed.mutual_close.unwrap().settlement_price,
            Some(41_000)
        );

        // Beyond the limits of the contract it is the limit.
        let low = contract.low_liquidation_price;
        let high = contract.high_liquidation_price;
        for (dollars, price) in [
            (low / 100 + 1, low + 100),
            (low / 100, low),
            (low / 100 - 1, low),
            (high / 100 - 1, high - 100),
            (high / 100, high),
            (high / 100 + 1, high),
        ] {
            world.chainlink_reports(dollars).await;
            let expected = (Some(price), Some(PriceSource::Chainlink));
            assert_eq!(preview(None).await, Ok(expected), "{dollars}");
        }

        // Chainlink's price gets old as well, and then nobody guesses.
        world.advance(17 * 60_000);
        assert!(preview(None).await.is_ok());
        world.advance(1_000);
        let refused = preview(None).await.unwrap_err().to_string();
        assert!(refused.contains("propose a refund"), "{refused}");
        assert!(preview(Some(39_000)).await.is_ok());
        let refund = world
            .app
            .preview_close(address, MutualCloseKind::Refund, None);
        assert_eq!(refund.await.unwrap().settlement_price_from, None);
        world.price_at(world.now() / 1_000, 42_000);
        assert_eq!(preview(None).await.unwrap().0, Some(42_000));

        // Chainlink has a price in dollars only.
        world.chainlink_reports(420).await;
        let euro = world.app.prices.oracle_for_unit("EUR").unwrap();
        let in_euros = Contract {
            oracle_public_key: euro.public_key.clone(),
            ..setup.contract.clone()
        };
        assert!(world.app.closing_price(&in_euros).await.is_err());
    }

    #[tokio::test]
    async fn a_refund_returns_what_each_side_put_in() {
        let setup = Setup::new().await;
        let world = &setup.world;
        let kind = Some(MutualCloseKind::Refund);
        let proposal = signed_close(&setup.contract, Side::Long, &world.long, kind, None);
        let proposed = setup.submit(proposal).await.unwrap();
        let request = proposed.mutual_close.unwrap().wallet_connect_requests.short;
        let signed = world.short.approve(&request);
        setup
            .submit(signed_by_wallet(Side::Short, signed))
            .await
            .unwrap();
        let balance = |trader: &Trader| world.chain.balance(&trader.address());
        assert_eq!(balance(&world.short), setup.contract.short_input_satoshis);
        assert_eq!(balance(&world.long), setup.contract.long_input_satoshis);
    }

    #[tokio::test]
    async fn the_price_has_to_be_one_the_contract_could_see() {
        let setup = Setup::new().await;
        let address = &setup.contract.contract_address;
        let (low, high) = (
            setup.contract.low_liquidation_price,
            setup.contract.high_liquidation_price,
        );
        for (price, expected) in [
            (0, false),
            (low - 1, false),
            (low, true),
            (high, true),
            (high + 1, false),
        ] {
            let kind = MutualCloseKind::EarlyMaturation;
            let preview = setup.world.app.preview_close(address, kind, Some(price));
            assert_eq!(preview.await.is_ok(), expected, "{price}");
        }
        // Without one it is the oracle's newest price, and a preview stores nothing.
        setup.world.next_price(43_210);
        let kind = MutualCloseKind::EarlyMaturation;
        let preview = setup.world.app.preview_close(address, kind, None).await;
        assert_eq!(preview.unwrap().settlement_price, Some(43_210));
        assert_eq!(setup.world.contract(address), setup.contract);
    }

    #[tokio::test]
    async fn a_signature_counts_for_its_own_side_and_terms_only() {
        let setup = Setup::new().await;
        let (contract, world) = (&setup.contract, &setup.world);
        let price = Some(41_000);
        let wrong_key = signed_close(contract, Side::Short, &world.long, EARLY, price);
        let refused = setup.refusal(wrong_key).await;
        assert!(refused.contains("with the short key"), "{refused}");
        let mut other_terms = signed_close(contract, Side::Short, &world.short, EARLY, price);
        other_terms.settlement_price = Some(41_001);
        assert!(setup.submit(other_terms).await.is_err());
        let mut nothing = signed_close(contract, Side::Short, &world.short, EARLY, price);
        nothing.signature_hex = None;
        assert!(setup.refusal(nothing).await.contains("Provide"));
        let nothing_open = signed_close(contract, Side::Long, &world.long, None, price);
        assert!(setup.refusal(nothing_open).await.contains("no open close"));

        // A wallet that was given another payout signed another transaction.
        let proposed = setup.propose(Side::Short, 41_000).await.unwrap();
        let request = proposed.mutual_close.unwrap().wallet_connect_requests.long;
        let signed = world.long.approve(&request);
        let mut tampered = Transaction::decode_hex(&signed).unwrap();
        tampered.outputs[1].value += 1;
        let tampered = signed_by_wallet(Side::Long, tampered.encode_hex());
        assert!(setup.submit(tampered).await.is_err());
        assert!(world.chain.ledger().sent.is_empty());
        let good = signed_by_wallet(Side::Long, signed);
        let closed = setup.submit(good).await.unwrap();
        assert_eq!(closed.status, ContractStatus::Settled);
    }

    #[tokio::test]
    async fn a_proposal_stands_until_it_expires() {
        let setup = Setup::new().await;
        setup.propose(Side::Short, 41_000).await.unwrap();
        // The side that proposed may change its mind; nothing is sent for one side alone.
        let changed = setup.propose(Side::Short, 41_500).await.unwrap();
        let close = changed.mutual_close.unwrap();
        assert_eq!(close.settlement_price, Some(41_500));
        assert!(!close.long_signed);

        setup.world.set_clock(close.expires_at_ms - 1);
        let refused = setup.propose(Side::Long, 42_000).await.unwrap_err();
        assert!(refused.to_string().contains("already signed a proposal"));
        setup.world.set_clock(close.expires_at_ms);
        let (contract, long) = (&setup.contract, &setup.world.long);
        let too_late = signed_close(contract, Side::Long, long, None, Some(41_500));
        assert!(setup.refusal(too_late).await.contains("no open close"));
        let replaced = setup.propose(Side::Long, 42_000).await.unwrap();
        assert_eq!(replaced.mutual_close.unwrap().proposed_by, Side::Long);
        assert!(setup.world.chain.ledger().sent.is_empty());
    }

    #[tokio::test]
    async fn a_close_the_network_refused_can_be_sent_again() {
        let setup = Setup::new().await;
        setup.propose(Side::Short, 41_000).await.unwrap();
        let answer = || {
            let (contract, long) = (&setup.contract, &setup.world.long);
            signed_close(contract, Side::Long, long, None, Some(41_000))
        };
        setup.world.chain.ledger().refusal = Some("mempool full".into());
        assert!(setup.refusal(answer()).await.contains("mempool full"));
        let waiting = setup.world.contract(&setup.contract.contract_address);
        assert_eq!(waiting.status, ContractStatus::Funded);
        assert!(waiting.mutual_close.unwrap().error.is_some());
        setup.world.chain.ledger().refusal = None;
        let closed = setup.submit(answer()).await.unwrap();
        assert_eq!(closed.status, ContractStatus::Settled);
    }

    #[tokio::test]
    async fn only_a_funded_contract_can_be_closed() {
        let world = World::new(&[]);
        let contract = world.new_contract(WEEK).await;
        let address = &contract.contract_address;
        let kind = MutualCloseKind::Refund;
        let refused = world.app.preview_close(address, kind, None).await;
        let refused = refused.err().unwrap().to_string();
        assert!(refused.contains("awaiting_funding"), "{refused}");
    }
}
