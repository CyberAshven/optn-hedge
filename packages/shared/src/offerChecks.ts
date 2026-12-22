import {
  binToHex,
  decodeTransaction,
  encodeTransaction,
  hash160,
  hexToBin,
  secp256k1,
  sha256,
} from '@bitauth/libauth';
import {
  offerShapeForSeries,
  type OnchainOffer,
  type PreparedOfferSpend,
} from './offerSeries.js';
import {
  addressToLocking,
  buildFillTransaction,
  buildOfferCancelTransaction,
  decodeOfferSpend,
  hedgeAmounts,
  lockingBytecodeToAddress,
  offerLockingBytecode,
  ownerLockingBytecode,
  p2sh32LockingBytecode,
  parseStartMessage,
  sameOfferShape,
  type FillLeg,
  type FillPlan,
  type OfferTerms,
  type ParsedStartMessage,
  type PlainCoin,
  type StartMessage,
} from './offerCovenant.js';
import { parseSeriesId } from './series.js';
import type { OracleCatalogEntry } from './types.js';

/**
 * Checks for transactions a server prepared, made by the side that signs. Each one rebuilds the transaction
 * from what the signer asked for and what the server claims, and returns the local copy only if it is
 * identical, so a signer never signs bytes it did not compute itself. A new offer needs no check: build it with
 * `buildOfferTerms` and `buildOfferFundingTransaction` from a price that passed `checkSignedPrice`.
 */

type SeriesOracle = Pick<OracleCatalogEntry, 'publicKey' | 'attestationScaling'>;

function assertSame(local: Parameters<typeof encodeTransaction>[0], preparedHex: string): void {
  if (binToHex(encodeTransaction(local)) !== preparedHex) {
    throw new Error('The server prepared a different transaction than requested; nothing was signed.');
  }
}

function assertSeries(terms: OfferTerms, seriesId: string, oracle: SeriesOracle): void {
  if (!sameOfferShape(terms, offerShapeForSeries(parseSeriesId(seriesId), oracle))) {
    throw new Error(`The offer does not have the terms of ${seriesId}.`);
  }
}

/** Oldest price a signer acts on, and how far ahead of this device's clock one may be. */
export const MAX_SIGNED_PRICE_AGE_SECONDS = 600;

/**
 * Reads a price message after checking that the oracle signed it, the same way the contracts do, and that it
 * is recent. A server can then neither invent a price nor bring back an old one.
 */
export function checkSignedPrice(
  signed: StartMessage,
  oraclePublicKey: string,
  now = Math.floor(Date.now() / 1000),
): ParsedStartMessage {
  const signature = hexToBin(signed.signatureHex);
  const digest = sha256.hash(hexToBin(signed.messageHex));
  if (
    signature.length !== 64 ||
    !secp256k1.verifySignatureSchnorr(signature, hexToBin(oraclePublicKey), digest)
  ) {
    throw new Error('The price is not signed by the oracle of this series; nothing was signed.');
  }
  const price = parseStartMessage(signed.messageHex);
  const age = now - price.timestamp;
  if (age > MAX_SIGNED_PRICE_AGE_SECONDS) {
    throw new Error(`The price was signed ${age} seconds ago; nothing was signed. Check this device's clock.`);
  }
  if (-age > MAX_SIGNED_PRICE_AGE_SECONDS) {
    throw new Error(`The price was signed ${-age} seconds from now; nothing was signed. Check this device's clock.`);
  }
  return price;
}

/** Highest settlement fee a taker accepts, of the nominal value. The longest contracts cost 0.83%. */
const TAKE_MAX_FEE_BPS = 100n;
/** Miner fees, contract dust, payout miner fee and change too small to send back. */
const TAKE_FIXED_ALLOWANCE = 4_600n;
/** A take whose start price is further than this from the price the taker sees is refused. */
const TAKE_MAX_PRICE_MOVE_BPS = 100;

/** The most a taker can end up paying to fill `lots` of an offer at `startPrice`. */
export function takeCostLimit(terms: OfferTerms, startPrice: bigint, lots: number): bigint {
  const { satsAtStart, shortInput, longInput } = hedgeAmounts(terms, startPrice, lots);
  const premium = (satsAtStart * BigInt(terms.limitPremiumBps)) / 10_000n;
  return (
    TAKE_FIXED_ALLOWANCE +
    (terms.side === 'long'
      ? shortInput + premium + (satsAtStart * TAKE_MAX_FEE_BPS) / 10_000n
      : longInput - premium)
  );
}

const coinOf = (offer: OnchainOffer): { txid: string; vout: number; satoshis: bigint } => ({
  txid: offer.txid,
  vout: offer.vout,
  satoshis: BigInt(offer.satoshis),
});

export interface CheckedTake extends FillPlan {
  /** Everything the taker's coins pay, miner fees included. */
  takerPays: bigint;
  /** Settlement fee outputs, paid by the short side. */
  feeSatoshis: bigint;
  contractAddress: string;
}

/** The transaction that fills `offer` against the taker's own coins, on the terms the offer shows. */
export function checkPreparedTake(args: {
  offer: OnchainOffer;
  prepared: PreparedOfferSpend;
  takerPubkey: string;
  lots: number;
  coins: ReadonlyArray<PlainCoin>;
  changeAddress: string;
  oracle: SeriesOracle;
  /** Oracle price the taker sees, in oracle units. */
  currentPrice: number;
  /** Unix seconds; defaults to this device's clock. */
  now?: number;
}): CheckedTake {
  const { offer, prepared, lots } = args;
  const { terms } = offer;
  assertSeries(terms, offer.seriesId, args.oracle);
  const transaction = decodeTransaction(hexToBin(prepared.unsignedTransactionHex));
  if (typeof transaction === 'string') throw new Error(`The server sent an unreadable transaction: ${transaction}`);
  const offerInput = transaction.inputs[terms.side === 'short' ? 0 : 1];
  const spend = decodeOfferSpend(offerInput?.unlockingBytecode ?? new Uint8Array());
  if (spend.kind !== 'fill') throw new Error('The server prepared something other than a fill.');

  const offerLeg: FillLeg = { kind: 'offer', terms, coin: coinOf(offer) };
  const takerLeg: FillLeg = {
    kind: 'coins',
    party: { pubkey: args.takerPubkey, publicKeyHash: hash160(hexToBin(args.takerPubkey)) },
    coins: args.coins,
    changeLockingBytecode: addressToLocking(args.changeAddress),
  };
  // Fee outputs are the server's choice; they are whatever is neither the contract nor either side's change.
  const own = new Set(
    [
      transaction.outputs[0]?.lockingBytecode ?? new Uint8Array(),
      addressToLocking(args.changeAddress),
      offerLockingBytecode({ ...terms, lots: Math.max(1, terms.lots - lots) }),
      ownerLockingBytecode(terms),
    ].map(binToHex),
  );
  const feeOutputs = transaction.outputs.filter((output) => !own.has(binToHex(output.lockingBytecode)));
  const plan = buildFillTransaction({
    shape: terms,
    short: terms.side === 'short' ? offerLeg : takerLeg,
    long: terms.side === 'short' ? takerLeg : offerLeg,
    start: spend.start,
    lots,
    premiumBps: terms.limitPremiumBps,
    feeOutputs,
  });
  assertSame(plan.transaction, prepared.unsignedTransactionHex);
  // The covenant checks this signature too, but only if the offer really is one: the signer cannot see that.
  checkSignedPrice(spend.start, args.oracle.publicKey, args.now);
  const moved = Math.abs(Number(plan.startPrice) - args.currentPrice) / args.currentPrice;
  if (!(moved * 10_000 <= TAKE_MAX_PRICE_MOVE_BPS)) {
    throw new Error('The contract would start at a price more than 1% away from the current one; try again.');
  }
  const takerPays = terms.side === 'short' ? plan.longPays : plan.shortPays;
  const limit = takeCostLimit(terms, plan.startPrice, lots);
  if (takerPays > limit) throw new Error(`The take costs ${takerPays} sats; at most ${limit} is right.`);
  return {
    ...plan,
    takerPays,
    feeSatoshis: feeOutputs.reduce((sum, output) => sum + output.valueSatoshis, 0n),
    contractAddress: lockingBytecodeToAddress(
      p2sh32LockingBytecode(plan.hedgeScript),
      args.changeAddress.startsWith('bchtest:') ? 'bchtest' : 'bitcoincash',
    ),
  };
}

/** The transaction that returns an offer's coins to the owner's own address. */
export function checkPreparedCancel(
  offer: OnchainOffer,
  prepared: PreparedOfferSpend,
): ReturnType<typeof buildOfferCancelTransaction> {
  const plan = buildOfferCancelTransaction({ terms: offer.terms, coin: coinOf(offer) });
  assertSame(plan.transaction, prepared.unsignedTransactionHex);
  return plan;
}
