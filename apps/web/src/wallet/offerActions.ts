import { api } from '../api';
import { loadCore, type OfferForm } from '../core/core';
import type { OnchainOffer, OraclePriceTick } from '../types';
import { keyOf, nowSeconds, outpointOf, sign, walletCoins } from './sign';
import type { WizardConnectWallet } from './wizardConnect';

/**
 * Posting, taking and cancelling on-chain offers. This page builds a new offer and a cancel itself. A take is built by
 * the server, which alone knows where the settlement fee goes, and checked here before the wallet sees it.
 */

export async function postOnchainOffer(
  wallet: WizardConnectWallet,
  form: OfferForm,
  tick: OraclePriceTick,
): Promise<OnchainOffer> {
  const [core, coins] = await Promise.all([loadCore(), walletCoins(wallet)]);
  const draft = core('postOffer', { form, tick, wallet: coins, now: nowSeconds() });
  return (await api.submitOnchainOffer({ transactionHex: await sign(wallet, draft) })).offer;
}

export async function takeOnchainOffer(
  wallet: WizardConnectWallet,
  offer: OnchainOffer,
  lots: number,
  tick: OraclePriceTick,
): Promise<{ offer: OnchainOffer; contractAddress: string }> {
  const [core, held] = await Promise.all([loadCore(), walletCoins(wallet)]);
  const satoshis = core('takeFunds', { terms: offer.terms, price: tick.priceValue, lots });
  const coins = core('chooseCoins', { wallet: held, satoshis });
  const takerPubkey = coins[0].publicKey;
  const changeAddress = keyOf(wallet, takerPubkey).address;
  const { prepared } = await api.prepareOnchainTake(offer.id, {
    takerPubkey,
    lots,
    fundingOutpoints: coins.map(outpointOf),
    changeAddress,
  });
  const { contractAddress, ...draft } = core('takeOffer', {
    offer,
    lots,
    coins,
    changeAddress,
    transactionHex: prepared.unsignedTransactionHex,
    tick,
    now: nowSeconds(),
  });
  const submitted = await api.submitOnchainSpend(offer.id, await sign(wallet, draft));
  return { offer: submitted.offer, contractAddress };
}

export async function cancelOnchainOffer(wallet: WizardConnectWallet, offer: OnchainOffer): Promise<OnchainOffer> {
  const core = await loadCore();
  const signed = await sign(wallet, core('cancelOffer', { offer }));
  return (await api.submitOnchainSpend(offer.id, signed)).offer;
}
