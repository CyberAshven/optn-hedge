import { api, type OracleWithTick } from '../api';
import type { UserIdentity } from '../components/Navbar';
import { loadCore, type DirectTerms } from '../core/core';
import type { ContractSide, EnrichedP2POffer, MatchedContract } from '../types';
import { saveOfferRecord } from './records';
import { coinsWith, keyOf } from './sign';
import type { WizardConnectWallet } from './wizardConnect';

/**
 * Making and taking offers with free terms. Neither needs a signature: the coins come in when a contract is funded. This
 * browser remembers the terms, so that it can check the contract before the wallet signs anything.
 */

/** Who trades: a connected wallet, or somebody who typed in an address and a key and funds contracts by hand. */
export type Trader = { wallet: WizardConnectWallet } | { identity: UserIdentity };

export const termsOf = (offer: DirectTerms): DirectTerms => ({
  unitCode: offer.unitCode,
  makerSide: offer.makerSide,
  mode: offer.mode,
  collateralBch: offer.collateralBch,
  lowLiquidationPriceMultiplier: offer.lowLiquidationPriceMultiplier,
  highLiquidationPriceMultiplier: offer.highLiquidationPriceMultiplier,
  durationInSeconds: offer.durationInSeconds,
  makerPremiumBps: offer.makerPremiumBps,
});

/** The key for one side of a contract with these terms, and where the contract pays out to. */
async function partyOf(
  trader: Trader,
  terms: DirectTerms,
  side: ContractSide,
  { latestTick }: OracleWithTick,
): Promise<{ address: string; publicKey: string }> {
  if ('identity' in trader) return trader.identity;
  if (!latestTick) throw new Error('There is no oracle price right now. Try again in a minute.');
  const core = await loadCore();
  const satoshis = core('directFunds', { terms, side, price: latestTick.priceValue });
  const [{ publicKey }] = await coinsWith(core, trader.wallet, satoshis);
  return { publicKey, address: keyOf(trader.wallet, publicKey).address };
}

export async function makeOffer(
  trader: Trader,
  terms: DirectTerms,
  oracle: OracleWithTick,
): Promise<{ offer: EnrichedP2POffer; cancelToken: string }> {
  const side = terms.makerSide;
  const { address, publicKey } = await partyOf(trader, terms, side, oracle);
  const { unitCode: _, ...asked } = terms;
  const made = await api.createOffer({
    ...asked,
    oraclePublicKey: oracle.publicKey,
    makerAddress: address,
    makerMutualRedeemPublicKey: publicKey,
  });
  if ('wallet' in trader) saveOfferRecord({ offerId: made.offer.id, side, publicKey, terms });
  return made;
}

export async function takeOffer(
  trader: Trader,
  offer: EnrichedP2POffer,
  oracle: OracleWithTick,
): Promise<MatchedContract> {
  const [terms, side] = [termsOf(offer), offer.takerSide];
  const { address, publicKey } = await partyOf(trader, terms, side, oracle);
  const { contract } = await api.takeOffer(offer.id, { takerAddress: address, takerMutualRedeemPublicKey: publicKey });
  if ('wallet' in trader) saveOfferRecord({ offerId: offer.id, side, publicKey, terms });
  return contract;
}
