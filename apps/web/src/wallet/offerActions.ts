import { binToHex, encodeTransaction, type Input, type Output, type TransactionCommon } from '@bitauth/libauth';
import {
  OFFER_CANCEL_ABI,
  OFFER_CONTRACT_NAME,
  OPTN_HEDGE_FEE_CONFIG,
  ORACLE_CATALOG,
  addressToLocking,
  buildOfferFundingTransaction,
  buildOfferTerms,
  checkPreparedCancel,
  checkPreparedTake,
  checkSignedPrice,
  offerFeeBpsForShape,
  offerShapeForSeries,
  parseSeriesId,
  requiredOfferSatoshis,
  takeCostLimit,
  type ContractSide,
  type OnchainOffer,
  type OfferTerms,
  type OracleCatalogEntry,
  type OraclePriceTick,
  type ParsedStartMessage,
  type PlainCoin,
} from '@optn-hedge/shared';
import { api } from '../api';
import { loadWalletCoins, selectCoins, type WalletCoin } from './walletActions';
import type { HdPathName, WalletAddress, WizardConnectWallet } from './wizardConnect';

/**
 * Posting, taking and cancelling on-chain offers. This page builds a new offer itself, from a price it checked
 * the oracle's signature on. The server prepares takes and cancels; the page rebuilds them and hands the wallet
 * its own copy, so a wrong transaction never reaches the wallet.
 */

export interface OfferForm {
  seriesId: string;
  side: ContractSide;
  lots: number;
  minFillLots: number;
  limitPremiumBps: number;
  priceRangeBps: number;
  validForSeconds: number;
}

/** The settlement oracle of a series, from this page's own code rather than from the server. */
export function oracleOfSeries(seriesId: string): OracleCatalogEntry {
  const { unitCode } = parseSeriesId(seriesId);
  const oracle = ORACLE_CATALOG.find((entry) => entry.unitCode === unitCode);
  if (!oracle) throw new Error(`No oracle for ${unitCode}.`);
  return oracle;
}

function termsOf(form: OfferForm, ownerPubkey: string, price: number, nowSeconds: number): OfferTerms {
  const shape = offerShapeForSeries(parseSeriesId(form.seriesId), oracleOfSeries(form.seriesId));
  return buildOfferTerms({
    ...form,
    shape,
    ownerPubkey,
    referencePrice: price,
    nowSeconds,
    feeBps: offerFeeBpsForShape(shape, OPTN_HEDGE_FEE_CONFIG),
  });
}

const deviceClock = (): number => Math.floor(Date.now() / 1000);

/** Coins an offer locks at the current price. Throws with the reason when the form is not valid. */
export function offerFunds(form: OfferForm, price: number): bigint {
  const anyKey = oracleOfSeries(form.seriesId).publicKey; // the amount does not depend on the owner
  return requiredOfferSatoshis(termsOf(form, anyKey, price, deviceClock()));
}

/** The price the page shows, after checking that the series' oracle signed it. */
function signedPrice(seriesId: string, tick: OraclePriceTick): ParsedStartMessage {
  const signed = checkSignedPrice(
    { messageHex: tick.rawMessageHex, signatureHex: tick.signatureHex },
    oracleOfSeries(seriesId).publicKey,
  );
  if (signed.price !== BigInt(tick.priceValue)) {
    throw new Error('The server shows a different price than the oracle signed; nothing was signed.');
  }
  return signed;
}

/** Coins to bring for a take: the most it can cost at the current price, with room for a small move. */
export function takeFunds(offer: OnchainOffer, price: number, lots: number): bigint {
  return takeCostLimit(offer.terms, BigInt(Math.max(1, Math.floor(price * 0.98))), lots);
}

const outpointOf = (coin: WalletCoin): string => `${coin.txid}:${coin.vout}`;

const plainCoins = (coins: ReadonlyArray<WalletCoin>): PlainCoin[] =>
  coins.map((coin) => ({
    txid: coin.txid,
    vout: coin.vout,
    satoshis: coin.satoshis,
    lockingBytecode: addressToLocking(coin.owner.address),
  }));

async function sign(
  wallet: WizardConnectWallet,
  plan: { transaction: TransactionCommon; sourceOutputs: ReadonlyArray<Input & Output> },
  coins: ReadonlyArray<WalletCoin>,
  userPrompt: string,
): Promise<string> {
  const mine = new Map(coins.map((coin) => [outpointOf(coin), coin.owner]));
  const inputPaths: Array<[number, HdPathName, number]> = [];
  plan.sourceOutputs.forEach((source, index) => {
    const owner = mine.get(`${binToHex(source.outpointTransactionHash)}:${source.outpointIndex}`);
    if (owner) inputPaths.push([index, owner.path, owner.index]);
  });
  return wallet.signTransaction({
    transactionHex: binToHex(encodeTransaction(plan.transaction)),
    sourceOutputs: plan.sourceOutputs as unknown as Array<Record<string, unknown>>,
    inputPaths,
    userPrompt,
  });
}

export async function postOnchainOffer(
  wallet: WizardConnectWallet,
  form: OfferForm,
  tick: OraclePriceTick,
): Promise<OnchainOffer> {
  const { price, timestamp } = signedPrice(form.seriesId, tick);
  // Room for the transaction's own fee.
  const coins = selectCoins(await loadWalletCoins(wallet), offerFunds(form, Number(price)) + 5_000n);
  const owner = coins[0].owner;
  // Not before the price it is based on, even when this device's clock is behind.
  const terms = termsOf(form, owner.publicKeyHex, Number(price), Math.max(deviceClock(), timestamp));
  const plan = buildOfferFundingTransaction({
    terms,
    coins: plainCoins(coins),
    changeLockingBytecode: addressToLocking(owner.address),
  });
  const signed = await sign(
    wallet,
    plan,
    coins,
    `Lock ${plan.satoshis} sats in an OPTN Hedge offer: ${form.side} ${form.lots} lots of ${form.seriesId}`,
  );
  return (await api.submitOnchainOffer({ transactionHex: signed })).offer;
}

export async function takeOnchainOffer(
  wallet: WizardConnectWallet,
  offer: OnchainOffer,
  lots: number,
  tick: OraclePriceTick,
): Promise<{ offer: OnchainOffer; contractAddress: string }> {
  const price = Number(signedPrice(offer.seriesId, tick).price);
  const coins = selectCoins(await loadWalletCoins(wallet), takeFunds(offer, price, lots));
  const taker = coins[0].owner;
  const { prepared } = await api.prepareOnchainTake(offer.id, {
    takerPubkey: taker.publicKeyHex,
    lots,
    fundingOutpoints: coins.map(outpointOf),
    changeAddress: taker.address,
  });
  const plan = checkPreparedTake({
    offer,
    prepared,
    takerPubkey: taker.publicKeyHex,
    lots,
    coins: plainCoins(coins),
    changeAddress: taker.address,
    oracle: oracleOfSeries(offer.seriesId),
    currentPrice: price,
  });
  const side = offer.terms.side === 'short' ? 'long' : 'short';
  const signed = await sign(
    wallet,
    plan,
    coins,
    `Open an OPTN Hedge contract: ${side} ${lots} lots of ${offer.seriesId} for ${plan.takerPays} sats`,
  );
  const submitted = await api.submitOnchainSpend(offer.id, signed);
  return { offer: submitted.offer, contractAddress: plan.contractAddress };
}

/** The wallet key that owns an offer, if it is one of the wallet's scanned addresses. */
export function offerOwner(addresses: ReadonlyArray<WalletAddress>, offer: OnchainOffer): WalletAddress | undefined {
  return addresses.find((address) => address.publicKeyHex === offer.terms.ownerPubkey);
}

export async function cancelOnchainOffer(wallet: WizardConnectWallet, offer: OnchainOffer): Promise<OnchainOffer> {
  const owner = offerOwner(wallet.addresses(), offer);
  if (!owner) throw new Error('This wallet does not hold the key of this offer.');
  const { prepared } = await api.prepareOnchainCancel(offer.id);
  const plan = checkPreparedCancel(offer, prepared);
  const signed = await wallet.signTransaction({
    transactionHex: binToHex(encodeTransaction(plan.transaction)),
    sourceOutputs: plan.sourceOutputs.map((source) => ({
      ...source,
      contract: {
        abiFunction: OFFER_CANCEL_ABI,
        redeemScript: plan.redeemScript,
        artifact: { contractName: OFFER_CONTRACT_NAME },
      },
    })),
    inputPaths: [[0, owner.path, owner.index]],
    userPrompt: `Cancel OPTN Hedge offer; ${plan.transaction.outputs[0].valueSatoshis} sats come back`,
  });
  return (await api.submitOnchainSpend(offer.id, signed)).offer;
}
