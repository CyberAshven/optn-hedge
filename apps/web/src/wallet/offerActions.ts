import { binToHex, encodeTransaction, type Input, type Output, type TransactionCommon } from '@bitauth/libauth';
import {
  OFFER_CANCEL_ABI,
  OFFER_CONTRACT_NAME,
  OPTN_HEDGE_FEE_CONFIG,
  ORACLE_CATALOG,
  addressToLocking,
  buildOfferTerms,
  checkPreparedCancel,
  checkPreparedOffer,
  checkPreparedTake,
  offerFeeBpsForShape,
  offerShapeForSeries,
  parseSeriesId,
  requiredOfferSatoshis,
  takeCostLimit,
  type ContractSide,
  type OnchainOffer,
  type OracleCatalogEntry,
  type PlainCoin,
  type PrepareOfferRequest,
} from '@optn-hedge/shared';
import { api } from '../api';
import { loadWalletCoins, selectCoins, type WalletCoin } from './walletActions';
import type { HdPathName, WalletAddress, WizardConnectWallet } from './wizardConnect';

/**
 * Posting, taking and cancelling on-chain offers. The server prepares each transaction; this page rebuilds it
 * from the request and hands the wallet its own copy, so a wrong transaction never reaches the wallet.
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

/** Coins an offer locks at the current price. Throws with the reason when the form is not valid. */
export function offerFunds(form: OfferForm, price: number): bigint {
  const oracle = oracleOfSeries(form.seriesId);
  const shape = offerShapeForSeries(parseSeriesId(form.seriesId), oracle);
  return requiredOfferSatoshis(
    buildOfferTerms({
      ...form,
      shape,
      ownerPubkey: oracle.publicKey, // any key: the amount does not depend on it
      referencePrice: price,
      nowSeconds: Math.floor(Date.now() / 1000),
      feeBps: offerFeeBpsForShape(shape, OPTN_HEDGE_FEE_CONFIG),
    }),
  );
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
  price: number,
): Promise<OnchainOffer> {
  // The server quotes from its own latest price, so leave some room.
  const needed = (offerFunds(form, price) * 101n) / 100n + 5_000n;
  const coins = selectCoins(await loadWalletCoins(wallet), needed);
  const owner = coins[0].owner;
  const request: PrepareOfferRequest = {
    ...form,
    ownerPubkey: owner.publicKeyHex,
    fundingOutpoints: coins.map(outpointOf),
    changeAddress: owner.address,
  };
  const { prepared } = await api.prepareOnchainOffer(request);
  const plan = checkPreparedOffer({
    request,
    prepared,
    coins: plainCoins(coins),
    oracle: oracleOfSeries(form.seriesId),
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
  price: number,
): Promise<{ offer: OnchainOffer; contractAddress: string }> {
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
