import {
  bigIntToVmNumber,
  binToHex,
  cashAddressToLockingBytecode,
  decodeAuthenticationInstructions,
  encodeDataPush,
  encodeTransaction,
  flattenBinArray,
  hash160,
  hash256,
  hexToBin,
  lockingBytecodeToCashAddress,
  numberToBinUint16LE,
  numberToBinUint32LE,
  utf8ToBin,
  vmNumberToBigInt,
  type Input,
  type Output,
  type TransactionCommon,
} from '@bitauth/libauth';
import { ANYHEDGE_V012_CODE, OFFER_COVENANT_CODE } from './generated/offerCovenant.js';
import { SATS_PER_BCH } from './math.js';
import { ANYHEDGE_DUST_LIMIT } from './optnFeeConfig.js';
import type { ContractSide } from './types.js';

/**
 * On-chain offers (contracts/offer.template.cash). The trader locks coins once; anyone may fill the offer
 * into an AnyHedge contract that matches the signed terms. Everything here is pure: no network, no keys.
 */

/** Terms a trader commits to on chain. Prices are oracle units, basis points are of the values named. */
export interface OfferTerms {
  /** Cancels the offer, receives change and payouts (P2PKH), co-signs early closes. */
  ownerPubkey: string;
  side: ContractSide;
  oraclePublicKey: string;
  /** Oracle units of one lot (currency units x attestation scaling). */
  nominalUnitsPerLot: number;
  /** Liquidation prices as basis points of the start price. */
  lowLiquidationBps: number;
  highLiquidationBps: number;
  isSimpleHedge: boolean;
  durationInSeconds: number;
  /** Of the nominal value. Short pays at most this, long receives at least this. */
  limitPremiumBps: number;
  /** Most a filler may take from this side for fee outputs, of the nominal value. */
  feeBps: number;
  /** Most a filler may take from this side per fill on top: miner fees, contract dust. */
  fixedCostSatoshis: number;
  minStartPrice: number;
  maxStartPrice: number;
  /** Start message timestamp window (unix seconds). */
  validFrom: number;
  validUntil: number;
  /** From this median time past on, anyone may send the coins back to the owner. */
  refundTime: number;
  minFillLots: number;
  lots: number;
}

export const OFFER_ANNOUNCEMENT_TAG = 'OHO1';
const ANNOUNCEMENT_BYTES = 117;
const BPS = 10_000n;
/** AnyHedge v0.12 payout transaction without the redeem script, at 1 sat/byte. */
export const ANYHEDGE_PAYOUT_BASE_BYTES = 289n;
export const OFFER_MAX_REFUND_FEE_SATOSHIS = 2_500n;
/** The covenant only enforces a change output from this value on. */
export const OFFER_CHANGE_DUST_SATOSHIS = 546n;
const P2SH32_DUST_SATOSHIS = 576n;
/** Worst-case signed P2PKH input (DER signature); Schnorr is 7 bytes shorter. */
const P2PKH_INPUT_BYTES = 148n;
const P2PKH_OUTPUT_BYTES = 34n;
const P2SH32_OUTPUT_BYTES = 44n;
const SEQUENCE_FINAL = 0xffffffff;
const SEQUENCE_LOCKTIME = 0xfffffffe;
export const OFFER_MAX_LOTS = 100_000;
export const OFFER_FEE_BPS_LIMIT = 1_000;
/** Covers a side's covenant input, change output and share of the common bytes at 1 sat/byte. */
export const OFFER_TX_COST_SATOSHIS = 2_000;
/** The long side also funds the payout miner fee and the contract's dust. */
export const OFFER_LONG_EXTRA_COST_SATOSHIS = 2_100;

/** What a side has to allow per fill on top of collateral, premium and fees. */
export function offerFixedCostSatoshis(side: ContractSide): number {
  return OFFER_TX_COST_SATOSHIS + (side === 'long' ? OFFER_LONG_EXTRA_COST_SATOSHIS : 0);
}

// ---------------------------------------------------------------------------
// Terms

const PUBKEY_PATTERN = /^(02|03)[0-9a-f]{64}$/;

function assertInteger(name: string, value: number, min: number, max: number): void {
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    throw new Error(`Offer ${name} must be an integer from ${min} to ${max}, got ${value}.`);
  }
}

const UINT31 = 0x7fffffff;

/**
 * Rejects terms the covenant could not honour. Every value also has to survive the script's own arithmetic,
 * and the AnyHedge script only accepts multi-byte prices (minimal pushes), hence the low-price floor.
 */
export function assertValidOfferTerms(terms: OfferTerms): void {
  if (!PUBKEY_PATTERN.test(terms.ownerPubkey)) throw new Error('Offer ownerPubkey must be a compressed public key.');
  if (!PUBKEY_PATTERN.test(terms.oraclePublicKey)) {
    throw new Error('Offer oraclePublicKey must be a compressed public key.');
  }
  if (terms.side !== 'short' && terms.side !== 'long') throw new Error('Offer side must be short or long.');
  if (typeof terms.isSimpleHedge !== 'boolean') throw new Error('Offer isSimpleHedge must be a boolean.');
  assertInteger('nominalUnitsPerLot', terms.nominalUnitsPerLot, 1, UINT31);
  assertInteger('lowLiquidationBps', terms.lowLiquidationBps, 1, 9_999);
  assertInteger('highLiquidationBps', terms.highLiquidationBps, 10_001, 1_000_000);
  assertInteger('durationInSeconds', terms.durationInSeconds, 7_200, UINT31);
  assertInteger('limitPremiumBps', terms.limitPremiumBps, -10_000, 10_000);
  assertInteger('feeBps', terms.feeBps, 0, OFFER_FEE_BPS_LIMIT);
  assertInteger('fixedCostSatoshis', terms.fixedCostSatoshis, 0, 100_000);
  assertInteger('minStartPrice', terms.minStartPrice, 1, UINT31);
  assertInteger('maxStartPrice', terms.maxStartPrice, terms.minStartPrice, UINT31);
  assertInteger('validFrom', terms.validFrom, 500_000_000, UINT31);
  assertInteger('validUntil', terms.validUntil, terms.validFrom, UINT31);
  assertInteger('refundTime', terms.refundTime, terms.validUntil, UINT31);
  assertInteger('lots', terms.lots, 1, OFFER_MAX_LOTS);
  assertInteger('minFillLots', terms.minFillLots, 1, OFFER_MAX_LOTS);
  // A filler may pick any price signed in the window. Keeping the window inside half the contract's life means
  // nobody can fill with a start price whose maturity price is already known. A later price in the window may
  // still liquidate the new contract at once, which is what `maxOfferWindowSeconds` keeps unlikely.
  if ((terms.refundTime - terms.validFrom) * 2 > terms.durationInSeconds) {
    throw new Error('Offer window (validFrom to refundTime) must be at most half the contract duration.');
  }
  const lowest = liquidationPrice(BigInt(terms.minStartPrice), terms.lowLiquidationBps);
  if (lowest <= 16n) throw new Error('Offer minStartPrice is too low for this liquidation price.');
  if (liquidationPrice(BigInt(terms.minStartPrice), terms.lowLiquidationBps) >= BigInt(terms.minStartPrice)) {
    throw new Error('Offer low liquidation price must be below the start price.');
  }
}

function liquidationPrice(startPrice: bigint, bps: number): bigint {
  return (startPrice * BigInt(bps) + 5_000n) / BPS;
}

// ---------------------------------------------------------------------------
// Redeem script and address

function pushNumber(value: bigint): Uint8Array {
  return encodeDataPush(bigIntToVmNumber(value));
}

export function offerRedeemScript(terms: OfferTerms): Uint8Array {
  // Reverse constructor order. `lots` is a fixed 4-byte push so a partial fill can replace it.
  return flattenBinArray([
    Uint8Array.of(4),
    numberToBinUint32LE(terms.lots),
    pushNumber(BigInt(terms.minFillLots)),
    pushNumber(BigInt(terms.refundTime)),
    pushNumber(BigInt(terms.validUntil)),
    pushNumber(BigInt(terms.validFrom)),
    pushNumber(BigInt(terms.maxStartPrice)),
    pushNumber(BigInt(terms.minStartPrice)),
    pushNumber(BigInt(terms.fixedCostSatoshis)),
    pushNumber(BigInt(terms.feeBps)),
    pushNumber(BigInt(terms.limitPremiumBps)),
    pushNumber(BigInt(terms.durationInSeconds)),
    pushNumber(terms.isSimpleHedge ? 1n : 0n),
    pushNumber(BigInt(terms.highLiquidationBps)),
    pushNumber(BigInt(terms.lowLiquidationBps)),
    pushNumber(BigInt(terms.nominalUnitsPerLot) * SATS_PER_BCH),
    encodeDataPush(hexToBin(terms.oraclePublicKey)),
    pushNumber(terms.side === 'short' ? 0n : 1n),
    encodeDataPush(hexToBin(terms.ownerPubkey)),
    hexToBin(OFFER_COVENANT_CODE),
  ]);
}

export function p2sh32LockingBytecode(redeemScript: Uint8Array): Uint8Array {
  return flattenBinArray([Uint8Array.of(0xaa, 0x20), hash256(redeemScript), Uint8Array.of(0x87)]);
}

export function p2pkhLockingBytecode(publicKeyHash: Uint8Array): Uint8Array {
  if (publicKeyHash.length !== 20) throw new Error('A public key hash is 20 bytes.');
  return flattenBinArray([Uint8Array.of(0x76, 0xa9, 0x14), publicKeyHash, Uint8Array.of(0x88, 0xac)]);
}

export function ownerLockingBytecode(terms: Pick<OfferTerms, 'ownerPubkey'>): Uint8Array {
  return p2pkhLockingBytecode(hash160(hexToBin(terms.ownerPubkey)));
}

export function offerLockingBytecode(terms: OfferTerms): Uint8Array {
  return p2sh32LockingBytecode(offerRedeemScript(terms));
}

export function lockingBytecodeToAddress(
  bytecode: Uint8Array,
  prefix: 'bitcoincash' | 'bchtest' | 'bchreg',
): string {
  const result = lockingBytecodeToCashAddress({ bytecode, prefix });
  if (typeof result === 'string') throw new Error(result);
  return result.address;
}

export function addressToLocking(address: string): Uint8Array {
  const result = cashAddressToLockingBytecode(address);
  if (typeof result === 'string') throw new Error(`Invalid address ${address}: ${result}`);
  return result.bytecode;
}

// ---------------------------------------------------------------------------
// OP_RETURN announcement: the terms travel with the coins, so any indexer can rebuild the book from the chain
// and the owner can cancel without any server.

export function encodeOfferAnnouncement(terms: OfferTerms): Uint8Array {
  const flags = (terms.side === 'long' ? 1 : 0) | (terms.isSimpleHedge ? 2 : 0);
  const premium = terms.limitPremiumBps < 0 ? terms.limitPremiumBps + 0x10000 : terms.limitPremiumBps;
  const data = flattenBinArray([
    hexToBin(terms.ownerPubkey),
    Uint8Array.of(flags),
    hexToBin(terms.oraclePublicKey),
    numberToBinUint32LE(terms.nominalUnitsPerLot),
    numberToBinUint16LE(terms.lowLiquidationBps),
    numberToBinUint32LE(terms.highLiquidationBps),
    numberToBinUint32LE(terms.durationInSeconds),
    numberToBinUint16LE(premium),
    numberToBinUint16LE(terms.feeBps),
    numberToBinUint32LE(terms.fixedCostSatoshis),
    numberToBinUint32LE(terms.minStartPrice),
    numberToBinUint32LE(terms.maxStartPrice),
    numberToBinUint32LE(terms.validFrom),
    numberToBinUint32LE(terms.validUntil),
    numberToBinUint32LE(terms.refundTime),
    numberToBinUint32LE(terms.minFillLots),
    numberToBinUint32LE(terms.lots),
  ]);
  return flattenBinArray([
    Uint8Array.of(0x6a),
    encodeDataPush(utf8ToBin(OFFER_ANNOUNCEMENT_TAG)),
    encodeDataPush(data),
  ]);
}

/** Terms from an announcement output, or null when the output is something else or holds invalid terms. */
export function decodeOfferAnnouncement(lockingBytecode: Uint8Array): OfferTerms | null {
  const header = flattenBinArray([
    Uint8Array.of(0x6a),
    encodeDataPush(utf8ToBin(OFFER_ANNOUNCEMENT_TAG)),
    Uint8Array.of(0x4c, ANNOUNCEMENT_BYTES),
  ]);
  if (lockingBytecode.length !== header.length + ANNOUNCEMENT_BYTES) return null;
  if (header.some((byte, index) => lockingBytecode[index] !== byte)) return null;
  const data = lockingBytecode.slice(header.length);
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  let offset = 0;
  const bytes = (length: number): Uint8Array => data.slice(offset, (offset += length));
  const uint32 = (): number => view.getUint32((offset += 4) - 4, true);
  const uint16 = (): number => view.getUint16((offset += 2) - 2, true);
  const int16 = (): number => view.getInt16((offset += 2) - 2, true);

  const ownerPubkey = binToHex(bytes(33));
  const flags = bytes(1)[0];
  if (flags > 3) return null;
  const terms: OfferTerms = {
    ownerPubkey,
    side: flags & 1 ? 'long' : 'short',
    isSimpleHedge: (flags & 2) !== 0,
    oraclePublicKey: binToHex(bytes(33)),
    nominalUnitsPerLot: uint32(),
    lowLiquidationBps: uint16(),
    highLiquidationBps: uint32(),
    durationInSeconds: uint32(),
    limitPremiumBps: int16(),
    feeBps: uint16(),
    fixedCostSatoshis: uint32(),
    minStartPrice: uint32(),
    maxStartPrice: uint32(),
    validFrom: uint32(),
    validUntil: uint32(),
    refundTime: uint32(),
    minFillLots: uint32(),
    lots: uint32(),
  };
  try {
    assertValidOfferTerms(terms);
  } catch {
    return null;
  }
  return terms;
}

// ---------------------------------------------------------------------------
// AnyHedge v0.12 amounts and script, identical to the vendored library and to the covenant

export interface HedgeAmounts {
  nominalUnitsXSats: bigint;
  lowLiquidationPrice: bigint;
  highLiquidationPrice: bigint;
  satsAtStart: bigint;
  satsAtHigh: bigint;
  payoutSats: bigint;
  shortInput: bigint;
  longInput: bigint;
}

type ShapeTerms = Pick<
  OfferTerms,
  'nominalUnitsPerLot' | 'lowLiquidationBps' | 'highLiquidationBps' | 'isSimpleHedge'
>;

export function hedgeAmounts(terms: ShapeTerms, startPrice: bigint, lots: number): HedgeAmounts {
  const nominalUnitsXSats = BigInt(terms.nominalUnitsPerLot) * BigInt(lots) * SATS_PER_BCH;
  const lowLiquidationPrice = liquidationPrice(startPrice, terms.lowLiquidationBps);
  const highLiquidationPrice = liquidationPrice(startPrice, terms.highLiquidationBps);
  const satsAtStart = nominalUnitsXSats / startPrice;
  const satsAtHigh = terms.isSimpleHedge ? 0n : nominalUnitsXSats / highLiquidationPrice;
  const payoutSats = nominalUnitsXSats / lowLiquidationPrice - satsAtHigh;
  const shortInput = satsAtStart - satsAtHigh;
  return {
    nominalUnitsXSats,
    lowLiquidationPrice,
    highLiquidationPrice,
    satsAtStart,
    satsAtHigh,
    payoutSats,
    shortInput,
    longInput: payoutSats - shortInput,
  };
}

/** Who ends up on one side of the AnyHedge contract. */
export interface HedgeParty {
  /** Compressed key that co-signs a mutual close. */
  pubkey: string;
  /** Payout goes to P2PKH of this hash. */
  publicKeyHash: Uint8Array;
}

export interface StartMessage {
  messageHex: string;
  signatureHex: string;
}

export interface ParsedStartMessage {
  timestamp: number;
  priceSequence: number;
  price: bigint;
}

export function parseStartMessage(messageHex: string): ParsedStartMessage {
  const message = hexToBin(messageHex);
  if (message.length !== 16) throw new Error('A price message is 16 bytes.');
  const view = new DataView(message.buffer, message.byteOffset, message.byteLength);
  const priceSequence = view.getInt32(8, true);
  if (priceSequence <= 0) throw new Error('Not a price message.');
  return { timestamp: view.getInt32(0, true), priceSequence, price: BigInt(view.getInt32(12, true)) };
}

export function hedgeRedeemScript(args: {
  terms: Pick<OfferTerms, 'oraclePublicKey' | 'durationInSeconds'>;
  amounts: HedgeAmounts;
  startTimestamp: number;
  short: HedgeParty;
  long: HedgeParty;
}): Uint8Array {
  const { amounts } = args;
  return flattenBinArray([
    pushNumber(BigInt(args.startTimestamp + args.terms.durationInSeconds)),
    pushNumber(BigInt(args.startTimestamp)),
    pushNumber(amounts.highLiquidationPrice),
    pushNumber(amounts.lowLiquidationPrice),
    pushNumber(amounts.payoutSats),
    pushNumber(amounts.satsAtHigh),
    pushNumber(amounts.nominalUnitsXSats),
    encodeDataPush(hexToBin(args.terms.oraclePublicKey)),
    encodeDataPush(p2pkhLockingBytecode(args.long.publicKeyHash)),
    encodeDataPush(p2pkhLockingBytecode(args.short.publicKeyHash)),
    Uint8Array.of(0x51),
    encodeDataPush(hexToBin(args.long.pubkey)),
    encodeDataPush(hexToBin(args.short.pubkey)),
    hexToBin(ANYHEDGE_V012_CODE),
  ]);
}

/** Miner fee the contract carries for its payout transaction. */
export function hedgePayoutMinerFee(redeemScript: Uint8Array): bigint {
  return ANYHEDGE_PAYOUT_BASE_BYTES + BigInt(redeemScript.length);
}

// ---------------------------------------------------------------------------
// What an offer may be charged

function premiumOf(satsAtStart: bigint, bps: number): bigint {
  return (satsAtStart * BigInt(bps)) / BPS;
}

/** Fee outputs a filler may charge this offer for a fill, on top of `fixedCostSatoshis`. */
export function offerFeeAllowance(terms: OfferTerms, startPrice: bigint, lots: number): bigint {
  return (hedgeAmounts(terms, startPrice, lots).satsAtStart * BigInt(terms.feeBps)) / BPS;
}

/** The most a fill of `lots` at `startPrice` can take out of the offer; the covenant enforces it. */
export function offerSpendLimit(terms: OfferTerms, startPrice: bigint, lots: number): bigint {
  const amounts = hedgeAmounts(terms, startPrice, lots);
  const costs = BigInt(terms.fixedCostSatoshis) + (amounts.satsAtStart * BigInt(terms.feeBps)) / BPS;
  const premium = premiumOf(amounts.satsAtStart, terms.limitPremiumBps);
  return terms.side === 'short'
    ? costs + amounts.shortInput + premium
    : costs + amounts.longInput - premium;
}

/**
 * Coins to lock so every fill in the price range is covered, however it is split. Collateral in sats is
 * largest at the lowest accepted price; what a fill does not use comes back as change.
 */
export function requiredOfferSatoshis(terms: OfferTerms): bigint {
  // Every fill but the last takes at least `minFillLots`.
  const maxFills = BigInt(Math.ceil(terms.lots / terms.minFillLots));
  const oneFill = offerSpendLimit(terms, BigInt(terms.minStartPrice), terms.lots);
  // Each extra fill pays the fixed costs again and may round a few sats up.
  return oneFill + (maxFills - 1n) * BigInt(terms.fixedCostSatoshis) + maxFills * 4n;
}

/** Why `terms` cannot be filled with this message and size, or null when the covenant would accept it. */
export function fillRejection(
  terms: OfferTerms,
  start: ParsedStartMessage,
  lots: number,
  satoshis: bigint,
): string | null {
  if (start.timestamp < terms.validFrom) return 'price message is older than the offer window';
  if (start.timestamp > terms.validUntil) return 'offer window has ended';
  if (start.price < BigInt(terms.minStartPrice)) return 'price is below the offer range';
  if (start.price > BigInt(terms.maxStartPrice)) return 'price is above the offer range';
  if (!Number.isSafeInteger(lots) || lots < 1 || lots > terms.lots) return 'size exceeds the offer';
  if (lots !== terms.lots && lots < terms.minFillLots) return 'size is below the minimum fill';
  if (offerSpendLimit(terms, start.price, lots) > satoshis) return 'offer does not hold enough coins';
  return null;
}

// ---------------------------------------------------------------------------
// Unlocking scripts

export const OFFER_CONTRACT_NAME = 'OptnHedgeOffer';
export const OFFER_CANCEL_ABI = {
  name: 'cancel',
  inputs: [{ name: 'ownerSignature', type: 'sig' }],
} as const;

export function offerFillUnlocking(args: {
  terms: OfferTerms;
  start: StartMessage;
  counterparty: HedgeParty;
  lots: number;
}): Uint8Array {
  return flattenBinArray([
    pushNumber(BigInt(args.lots)),
    encodeDataPush(args.counterparty.publicKeyHash),
    encodeDataPush(hexToBin(args.counterparty.pubkey)),
    encodeDataPush(hexToBin(args.start.signatureHex)),
    encodeDataPush(hexToBin(args.start.messageHex)),
    Uint8Array.of(0x00),
    encodeDataPush(offerRedeemScript(args.terms)),
  ]);
}

export function offerCancelUnlocking(terms: OfferTerms, signature: Uint8Array): Uint8Array {
  return flattenBinArray([
    encodeDataPush(signature),
    Uint8Array.of(0x51),
    encodeDataPush(offerRedeemScript(terms)),
  ]);
}

export function offerRefundUnlocking(terms: OfferTerms): Uint8Array {
  return flattenBinArray([Uint8Array.of(0x52), encodeDataPush(offerRedeemScript(terms))]);
}

export type OfferSpend =
  | { kind: 'fill'; lots: number; start: StartMessage; counterparty: HedgeParty }
  | { kind: 'cancel' }
  | { kind: 'refund' };

/** Reads how an offer input was spent. */
export function decodeOfferSpend(unlockingBytecode: Uint8Array): OfferSpend {
  const pushes = decodeAuthenticationInstructions(unlockingBytecode).map((instruction) => {
    if ('data' in instruction && instruction.data) return instruction.data;
    const { opcode } = instruction;
    if (opcode === 0) return new Uint8Array();
    if (opcode >= 0x51 && opcode <= 0x60) return Uint8Array.of(opcode - 0x50);
    throw new Error('Offer input is not push-only.');
  });
  const selector = pushes[pushes.length - 2];
  if (!selector || pushes.length < 2) throw new Error('Offer input has no function selector.');
  if (pushes.length === 3 && selector[0] === 1) return { kind: 'cancel' };
  if (pushes.length === 2 && selector[0] === 2) return { kind: 'refund' };
  if (pushes.length !== 7 || selector.length !== 0) throw new Error('Unknown offer spend.');
  const lots = vmNumberToBigInt(pushes[0]);
  if (typeof lots === 'string') throw new Error(lots);
  return {
    kind: 'fill',
    lots: Number(lots),
    counterparty: { publicKeyHash: pushes[1], pubkey: binToHex(pushes[2]) },
    start: { signatureHex: binToHex(pushes[3]), messageHex: binToHex(pushes[4]) },
  };
}

// ---------------------------------------------------------------------------
// Transactions

export interface PlainCoin {
  txid: string;
  vout: number;
  satoshis: bigint;
  lockingBytecode: Uint8Array;
}

export interface OfferCoin {
  txid: string;
  vout: number;
  satoshis: bigint;
}

/** One side of a fill: a resting offer, or somebody's ordinary P2PKH coins. */
export type FillLeg =
  | { kind: 'offer'; terms: OfferTerms; coin: OfferCoin }
  | { kind: 'coins'; party: HedgeParty; coins: ReadonlyArray<PlainCoin>; changeLockingBytecode: Uint8Array };

export interface FillPlan {
  transaction: TransactionCommon;
  /** Aligned with the inputs. An empty unlocking bytecode still needs its owner's signature. */
  sourceOutputs: Array<Input & Output>;
  amounts: HedgeAmounts;
  hedgeScript: Uint8Array;
  startTimestamp: number;
  startPrice: bigint;
  premiumSatoshis: bigint;
  minerFeeSatoshis: bigint;
  /** What each side pays into the transaction, net of its change. */
  shortPays: bigint;
  longPays: bigint;
  /** Offers that stay open with fewer lots, by side. */
  remainders: Partial<Record<ContractSide, { terms: OfferTerms; vout: number; satoshis: bigint }>>;
}

const SHAPE_FIELDS = [
  'oraclePublicKey',
  'nominalUnitsPerLot',
  'lowLiquidationBps',
  'highLiquidationBps',
  'isSimpleHedge',
  'durationInSeconds',
] as const;

export type OfferShape = Pick<OfferTerms, (typeof SHAPE_FIELDS)[number]>;

export function sameOfferShape(a: OfferShape, b: OfferShape): boolean {
  return SHAPE_FIELDS.every((field) => a[field] === b[field]);
}

function partyOf(leg: FillLeg): HedgeParty {
  if (leg.kind === 'coins') return leg.party;
  return { pubkey: leg.terms.ownerPubkey, publicKeyHash: hash160(hexToBin(leg.terms.ownerPubkey)) };
}

function sourceOutput(
  coin: { txid: string; vout: number; satoshis: bigint },
  lockingBytecode: Uint8Array,
  unlockingBytecode: Uint8Array,
  sequenceNumber: number,
): Input & Output {
  return {
    outpointTransactionHash: hexToBin(coin.txid),
    outpointIndex: coin.vout,
    sequenceNumber,
    unlockingBytecode,
    lockingBytecode,
    valueSatoshis: coin.satoshis,
  };
}

function pushLength(length: number): bigint {
  return length < 0xfd ? 1n : 3n;
}

function outputSize(output: Output): bigint {
  return 9n + BigInt(output.lockingBytecode.length);
}

/** A fill that cannot be built because of one of the offers in it. */
export class OfferFillError extends Error {
  constructor(
    readonly side: ContractSide,
    message: string,
  ) {
    super(message);
  }
}

/**
 * Builds the transaction that turns two sides into one AnyHedge contract. The short side pays its collateral,
 * the premium and the fee outputs; the long side pays its collateral, the payout miner fee and the contract's
 * dust, less the premium. Each side also pays for its own inputs, its change and half of the shared bytes.
 */
export function buildFillTransaction(args: {
  shape: OfferShape;
  short: FillLeg;
  long: FillLeg;
  start: StartMessage;
  lots: number;
  premiumBps: number;
  feeOutputs: ReadonlyArray<Output>;
  feeRateSatsPerByte?: bigint;
}): FillPlan {
  const { short, long, shape, lots } = args;
  const feeRate = args.feeRateSatsPerByte ?? 1n;
  const start = parseStartMessage(args.start.messageHex);
  if (short.kind === 'coins' && long.kind === 'coins') throw new Error('A fill needs at least one offer.');
  if (!Number.isSafeInteger(lots) || lots < 1) throw new Error('lots must be a positive integer.');
  for (const [side, leg] of [['short', short], ['long', long]] as const) {
    if (leg.kind === 'coins') {
      if (leg.coins.length === 0) throw new Error(`The ${side} side has no coins.`);
      continue;
    }
    if (leg.terms.side !== side) throw new Error(`The ${side} side was given a ${leg.terms.side} offer.`);
    if (!sameOfferShape(leg.terms, shape)) {
      throw new OfferFillError(side, `The ${side} offer has different contract terms.`);
    }
    const rejection = fillRejection(leg.terms, start, lots, leg.coin.satoshis);
    if (rejection) throw new OfferFillError(side, `The ${side} offer cannot be filled: ${rejection}.`);
    const crossed =
      side === 'short'
        ? args.premiumBps <= leg.terms.limitPremiumBps
        : args.premiumBps >= leg.terms.limitPremiumBps;
    if (!crossed) {
      throw new OfferFillError(side, `Premium ${args.premiumBps} bps is outside the ${side} offer's limit.`);
    }
  }

  const amounts = hedgeAmounts(shape, start.price, lots);
  const parties = { short: partyOf(short), long: partyOf(long) };
  const hedgeScript = hedgeRedeemScript({
    terms: shape,
    amounts,
    startTimestamp: start.timestamp,
    short: parties.short,
    long: parties.long,
  });
  const contractOutput: Output = {
    lockingBytecode: p2sh32LockingBytecode(hedgeScript),
    valueSatoshis: amounts.payoutSats + ANYHEDGE_DUST_LIMIT + hedgePayoutMinerFee(hedgeScript),
  };
  const premium = premiumOf(amounts.satsAtStart, args.premiumBps);
  const feeTotal = args.feeOutputs.reduce((sum, output) => sum + output.valueSatoshis, 0n);

  const sharedBytes =
    8n + 1n + 1n + outputSize(contractOutput) + args.feeOutputs.reduce((sum, output) => sum + outputSize(output), 0n);
  const longShared = sharedBytes / 2n;

  const settle = (
    side: ContractSide,
    leg: FillLeg,
    due: bigint,
    shared: bigint,
  ): { inputs: Array<Input & Output>; change: Output | null; paid: bigint; remainder?: OfferTerms } => {
    if (leg.kind === 'coins') {
      const inputs = leg.coins.map((coin) =>
        sourceOutput(coin, coin.lockingBytecode, new Uint8Array(), SEQUENCE_FINAL),
      );
      const total = leg.coins.reduce((sum, coin) => sum + coin.satoshis, 0n);
      const base = due + (BigInt(inputs.length) * P2PKH_INPUT_BYTES + shared) * feeRate;
      if (total < base) {
        throw new Error(`The ${side} side needs ${base} sats but its coins hold ${total}.`);
      }
      const change = total - base - P2PKH_OUTPUT_BYTES * feeRate;
      if (change < OFFER_CHANGE_DUST_SATOSHIS) return { inputs, change: null, paid: total };
      return {
        inputs,
        change: { lockingBytecode: leg.changeLockingBytecode, valueSatoshis: change },
        paid: total - change,
      };
    }
    const unlocking = offerFillUnlocking({
      terms: leg.terms,
      start: args.start,
      counterparty: side === 'short' ? parties.long : parties.short,
      lots,
    });
    const input = sourceOutput(leg.coin, offerLockingBytecode(leg.terms), unlocking, SEQUENCE_FINAL);
    const inputBytes = 40n + pushLength(unlocking.length) + BigInt(unlocking.length);
    const partial = lots < leg.terms.lots;
    const changeBytes = partial ? P2SH32_OUTPUT_BYTES : P2PKH_OUTPUT_BYTES;
    const cost = due + (inputBytes + changeBytes + shared) * feeRate;
    const limit = offerSpendLimit(leg.terms, start.price, lots);
    if (cost > limit) {
      throw new OfferFillError(side, `The fill costs the ${side} offer ${cost} sats; its terms allow ${limit}.`);
    }
    const change = leg.coin.satoshis - cost;
    if (partial) {
      if (change < P2SH32_DUST_SATOSHIS) {
        throw new OfferFillError(side, `The ${side} offer's remainder would be dust.`);
      }
      const remainder = { ...leg.terms, lots: leg.terms.lots - lots };
      return {
        inputs: [input],
        change: { lockingBytecode: offerLockingBytecode(remainder), valueSatoshis: change },
        paid: cost,
        remainder,
      };
    }
    if (change < OFFER_CHANGE_DUST_SATOSHIS) {
      return { inputs: [input], change: null, paid: leg.coin.satoshis };
    }
    return {
      inputs: [input],
      change: { lockingBytecode: ownerLockingBytecode(leg.terms), valueSatoshis: change },
      paid: cost,
    };
  };

  const shortSide = settle('short', short, amounts.shortInput + premium + feeTotal, sharedBytes - longShared);
  const longSide = settle(
    'long',
    long,
    contractOutput.valueSatoshis - amounts.shortInput - premium,
    longShared,
  );

  // Covenant rule: input 0 / output 1 belong to the short offer, input 1 / output 2 to the long offer.
  const sourceOutputs = [
    shortSide.inputs[0],
    longSide.inputs[0],
    ...shortSide.inputs.slice(1),
    ...longSide.inputs.slice(1),
  ];
  const fees = [...args.feeOutputs];
  const outputs: Output[] = [contractOutput];
  if (shortSide.change) outputs.push(shortSide.change);
  else if (longSide.change) {
    // Keep the long side's change at index 2 when the short side has none.
    outputs.push(fees.shift() ?? { lockingBytecode: Uint8Array.of(0x6a), valueSatoshis: 0n });
  }
  if (longSide.change) outputs.push(longSide.change);
  outputs.push(...fees);

  const transaction: TransactionCommon = {
    version: 2,
    locktime: 0,
    inputs: sourceOutputs.map(({ outpointTransactionHash, outpointIndex, sequenceNumber, unlockingBytecode }) => ({
      outpointTransactionHash,
      outpointIndex,
      sequenceNumber,
      unlockingBytecode,
    })),
    outputs,
  };
  const inputTotal = sourceOutputs.reduce((sum, output) => sum + output.valueSatoshis, 0n);
  const outputTotal = outputs.reduce((sum, output) => sum + output.valueSatoshis, 0n);
  const remainders: FillPlan['remainders'] = {};
  if (shortSide.remainder && shortSide.change) {
    remainders.short = { terms: shortSide.remainder, vout: 1, satoshis: shortSide.change.valueSatoshis };
  }
  if (longSide.remainder && longSide.change) {
    remainders.long = { terms: longSide.remainder, vout: 2, satoshis: longSide.change.valueSatoshis };
  }
  return {
    transaction,
    sourceOutputs,
    amounts,
    hedgeScript,
    startTimestamp: start.timestamp,
    startPrice: start.price,
    premiumSatoshis: premium,
    minerFeeSatoshis: inputTotal - outputTotal,
    shortPays: shortSide.paid,
    longPays: longSide.paid,
    remainders,
  };
}

/** Unsigned funding transaction of a new offer: the locked coins, the announcement and the change. */
export function buildOfferFundingTransaction(args: {
  terms: OfferTerms;
  coins: ReadonlyArray<PlainCoin>;
  changeLockingBytecode: Uint8Array;
  /** Defaults to `requiredOfferSatoshis(terms)`. */
  satoshis?: bigint;
  feeRateSatsPerByte?: bigint;
}): { transaction: TransactionCommon; sourceOutputs: Array<Input & Output>; satoshis: bigint } {
  assertValidOfferTerms(args.terms);
  if (args.coins.length === 0) throw new Error('Funding an offer needs at least one coin.');
  const feeRate = args.feeRateSatsPerByte ?? 1n;
  const required = requiredOfferSatoshis(args.terms);
  const satoshis = args.satoshis ?? required;
  if (satoshis < required) throw new Error(`The offer needs ${required} sats to be fillable at every accepted price.`);
  const sourceOutputs = args.coins.map((coin) =>
    sourceOutput(coin, coin.lockingBytecode, new Uint8Array(), SEQUENCE_FINAL),
  );
  const outputs: Output[] = [
    { lockingBytecode: offerLockingBytecode(args.terms), valueSatoshis: satoshis },
    { lockingBytecode: encodeOfferAnnouncement(args.terms), valueSatoshis: 0n },
  ];
  const total = args.coins.reduce((sum, coin) => sum + coin.satoshis, 0n);
  const bytes =
    8n +
    pushLength(args.coins.length) +
    1n +
    BigInt(args.coins.length) * P2PKH_INPUT_BYTES +
    outputs.reduce((sum, output) => sum + outputSize(output), 0n);
  const fee = bytes * feeRate;
  if (total < satoshis + fee) {
    throw new Error(`The coins hold ${total} sats; ${satoshis + fee} are needed.`);
  }
  const change = total - satoshis - fee - P2PKH_OUTPUT_BYTES * feeRate;
  if (change >= OFFER_CHANGE_DUST_SATOSHIS) {
    outputs.push({ lockingBytecode: args.changeLockingBytecode, valueSatoshis: change });
  }
  return {
    transaction: {
      version: 2,
      locktime: 0,
      inputs: sourceOutputs.map(({ outpointTransactionHash, outpointIndex, sequenceNumber, unlockingBytecode }) => ({
        outpointTransactionHash,
        outpointIndex,
        sequenceNumber,
        unlockingBytecode,
      })),
      outputs,
    },
    sourceOutputs,
    satoshis,
  };
}

/** Placeholder a wc2-bch-bcr wallet replaces with its signature for a `sig` argument. */
export const SIGNATURE_PLACEHOLDER = new Uint8Array(65);

/** Sends an offer's coins back to the owner. Unlocking bytecode is a placeholder until the owner signs. */
export function buildOfferCancelTransaction(args: {
  terms: OfferTerms;
  coin: OfferCoin;
  /** Defaults to the owner's own address. */
  toLockingBytecode?: Uint8Array;
  feeRateSatsPerByte?: bigint;
}): { transaction: TransactionCommon; sourceOutputs: Array<Input & Output>; redeemScript: Uint8Array } {
  const feeRate = args.feeRateSatsPerByte ?? 1n;
  const unlockingBytecode = offerCancelUnlocking(args.terms, SIGNATURE_PLACEHOLDER);
  const source = sourceOutput(args.coin, offerLockingBytecode(args.terms), unlockingBytecode, SEQUENCE_FINAL);
  const lockingBytecode = args.toLockingBytecode ?? ownerLockingBytecode(args.terms);
  const transaction: TransactionCommon = {
    version: 2,
    locktime: 0,
    inputs: [
      {
        outpointTransactionHash: source.outpointTransactionHash,
        outpointIndex: source.outpointIndex,
        sequenceNumber: source.sequenceNumber,
        unlockingBytecode,
      },
    ],
    outputs: [{ lockingBytecode, valueSatoshis: args.coin.satoshis }],
  };
  const valueSatoshis = args.coin.satoshis - BigInt(encodeTransaction(transaction).length) * feeRate;
  if (valueSatoshis < OFFER_CHANGE_DUST_SATOSHIS) throw new Error('The offer holds too little to send back.');
  return {
    transaction: { ...transaction, outputs: [{ lockingBytecode, valueSatoshis }] },
    sourceOutputs: [source],
    redeemScript: offerRedeemScript(args.terms),
  };
}

/** The permissionless refund of an expired offer: complete, needs no signature. */
export function buildOfferRefundTransaction(args: {
  terms: OfferTerms;
  coin: OfferCoin;
  feeRateSatsPerByte?: bigint;
}): { transaction: TransactionCommon; sourceOutputs: Array<Input & Output> } {
  const feeRate = args.feeRateSatsPerByte ?? 1n;
  const source = sourceOutput(
    args.coin,
    offerLockingBytecode(args.terms),
    offerRefundUnlocking(args.terms),
    SEQUENCE_LOCKTIME,
  );
  const lockingBytecode = ownerLockingBytecode(args.terms);
  const transaction: TransactionCommon = {
    version: 2,
    locktime: args.terms.refundTime,
    inputs: [
      {
        outpointTransactionHash: source.outpointTransactionHash,
        outpointIndex: source.outpointIndex,
        sequenceNumber: source.sequenceNumber,
        unlockingBytecode: source.unlockingBytecode,
      },
    ],
    outputs: [{ lockingBytecode, valueSatoshis: args.coin.satoshis }],
  };
  const fee = BigInt(encodeTransaction(transaction).length) * feeRate;
  if (fee > OFFER_MAX_REFUND_FEE_SATOSHIS) throw new Error('Refund fee is above the covenant limit.');
  const valueSatoshis = args.coin.satoshis - fee;
  if (valueSatoshis < OFFER_CHANGE_DUST_SATOSHIS) throw new Error('The offer holds too little to send back.');
  return {
    transaction: { ...transaction, outputs: [{ lockingBytecode, valueSatoshis }] },
    sourceOutputs: [source],
  };
}
