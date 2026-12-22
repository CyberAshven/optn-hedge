import {
  assertValidOfferTerms,
  hedgeAmounts,
  offerFixedCostSatoshis,
  type OfferShape,
  type OfferTerms,
} from './offerCovenant.js';
import { calculateOptnHedgeFeeTotalSatoshis, type OptnHedgeFeeConfig } from './optnFeeConfig.js';
import { SERIES_PRODUCTS, SERIES_TENOR_SECONDS, lotsToNominalUnits, type SeriesSpec } from './series.js';
import type { ContractSide, OracleCatalogEntry } from './types.js';

type SeriesOracle = Pick<OracleCatalogEntry, 'publicKey' | 'attestationScaling'>;

const toBps = (multiplier: number): number => Math.round(multiplier * 10_000);

/** The contract terms every on-chain offer of a series shares. */
export function offerShapeForSeries(spec: SeriesSpec, oracle: SeriesOracle): OfferShape {
  return {
    oraclePublicKey: oracle.publicKey.toLowerCase(),
    nominalUnitsPerLot: lotsToNominalUnits(1, oracle.attestationScaling),
    lowLiquidationBps: toBps(spec.shape.lowLiquidationPriceMultiplier),
    highLiquidationBps: toBps(spec.shape.highLiquidationPriceMultiplier),
    isSimpleHedge: spec.shape.mode === 'hedge',
    durationInSeconds: spec.durationInSeconds,
  };
}

/** The series an offer belongs to, or null when its terms match none. */
export function seriesIdForShape(
  shape: OfferShape,
  oracle: SeriesOracle & Pick<OracleCatalogEntry, 'unitCode'>,
): string | null {
  if (shape.oraclePublicKey !== oracle.publicKey.toLowerCase()) return null;
  if (shape.nominalUnitsPerLot !== lotsToNominalUnits(1, oracle.attestationScaling)) return null;
  const tenor = Object.entries(SERIES_TENOR_SECONDS).find(([, seconds]) => seconds === shape.durationInSeconds);
  const product = Object.entries(SERIES_PRODUCTS).find(
    ([, value]) =>
      toBps(value.lowLiquidationPriceMultiplier) === shape.lowLiquidationBps &&
      toBps(value.highLiquidationPriceMultiplier) === shape.highLiquidationBps &&
      (value.mode === 'hedge') === shape.isSimpleHedge,
  );
  return tenor && product ? `${oracle.unitCode}-${product[0]}-${tenor[0]}` : null;
}

/**
 * Fee allowance a short offer needs for the settlement fee schedule, in basis points of the nominal value.
 * The schedule is proportional to size, so one large sample gives the ratio; rounded up with 1 bp to spare.
 */
export function offerFeeBpsForShape(
  shape: OfferShape,
  feeConfig: Pick<OptnHedgeFeeConfig, 'bps' | 'feeMultiplier'>,
): number {
  const startPrice = 20_000n;
  const lots = 1_000;
  const amounts = hedgeAmounts(shape, startPrice, lots);
  const fee = calculateOptnHedgeFeeTotalSatoshis({
    contractCollateralSatoshis: amounts.payoutSats,
    bps: feeConfig.bps,
    maxUsd: 0,
    maxSatoshis: 0n,
    nominalUnits: shape.nominalUnitsPerLot * lots,
    startPrice,
    longInputInSatoshis: amounts.longInput,
    durationInSeconds: shape.durationInSeconds,
    feeMultiplier: feeConfig.feeMultiplier,
  });
  return fee === 0n ? 0 : Number((fee * 10_000n + amounts.satsAtStart - 1n) / amounts.satsAtStart) + 1;
}

const DAY = 86_400;

/**
 * Longest an offer may rest. Whoever fills it may start from any price signed in the window and settle at once
 * against a later one that liquidates the owner. The owner cannot prevent that, so the window is short where the
 * liquidation price is close: 25% away on a 4x long, 50% and 100% on the 2x sides, out of reach otherwise.
 */
export function maxOfferWindowSeconds(
  shape: Pick<OfferShape, 'durationInSeconds' | 'lowLiquidationBps' | 'highLiquidationBps'>,
  side: ContractSide,
): number {
  const distanceBps = side === 'long' ? 10_000 - shape.lowLiquidationBps : shape.highLiquidationBps - 10_000;
  const longest = distanceBps < 5_000 ? DAY : distanceBps <= 10_000 ? 3 * DAY : 7 * DAY;
  return Math.min(Math.floor(shape.durationInSeconds / 2), longest);
}

export interface OfferTermsRequest {
  shape: OfferShape;
  side: ContractSide;
  ownerPubkey: string;
  lots: number;
  minFillLots?: number;
  limitPremiumBps: number;
  /** Current oracle price; the accepted range is this price plus and minus `priceRangeBps`. */
  referencePrice: number;
  priceRangeBps: number;
  nowSeconds: number;
  validForSeconds: number;
  feeBps: number;
}

/** Complete, validated terms from what a trader chooses. */
export function buildOfferTerms(request: OfferTermsRequest): OfferTerms {
  if (!Number.isInteger(request.priceRangeBps) || request.priceRangeBps < 10 || request.priceRangeBps > 5_000) {
    throw new Error('priceRangeBps must be an integer from 10 to 5000.');
  }
  const longestWindow = maxOfferWindowSeconds(request.shape, request.side);
  if (
    !Number.isInteger(request.validForSeconds) ||
    request.validForSeconds < 600 ||
    request.validForSeconds > longestWindow
  ) {
    throw new Error(`validForSeconds must be an integer from 600 to ${longestWindow} for this side of this contract.`);
  }
  const validUntil = request.nowSeconds + request.validForSeconds;
  const terms: OfferTerms = {
    ...request.shape,
    ownerPubkey: request.ownerPubkey,
    side: request.side,
    limitPremiumBps: request.limitPremiumBps,
    feeBps: request.side === 'short' ? request.feeBps : 0,
    fixedCostSatoshis: offerFixedCostSatoshis(request.side),
    minStartPrice: Math.ceil((request.referencePrice * (10_000 - request.priceRangeBps)) / 10_000),
    maxStartPrice: Math.floor((request.referencePrice * (10_000 + request.priceRangeBps)) / 10_000),
    validFrom: request.nowSeconds,
    validUntil,
    refundTime: validUntil,
    minFillLots: request.minFillLots ?? Math.max(1, Math.ceil(request.lots / 10)),
    lots: request.lots,
  };
  if (terms.minFillLots > terms.lots) throw new Error('minFillLots cannot be larger than lots.');
  assertValidOfferTerms(terms);
  return terms;
}

export type OnchainOfferStatus =
  | 'open'
  | 'filled'
  | 'cancelled'
  | 'refunded'
  /** The funding transaction disappeared from the chain before it confirmed. */
  | 'dropped';

export interface OnchainOfferFill {
  txid: string;
  contractAddress: string;
  lots: number;
  startPrice: number;
  premiumBps: number;
  filledAtMs: number;
}

/** An on-chain offer as indexed by the server. Anyone can rebuild it from the funding transaction. */
export interface OnchainOffer {
  /** Funding outpoint "txid:vout"; stays the same across partial fills. */
  id: string;
  seriesId: string;
  /** `terms.lots` is what is left. */
  terms: OfferTerms;
  originalLots: number;
  status: OnchainOfferStatus;
  /** The coin that holds the offer now. */
  txid: string;
  vout: number;
  satoshis: string;
  address: string;
  /** Arrival order in this book (time priority). */
  seq: number;
  createdAtMs: number;
  fills: OnchainOfferFill[];
  /** Transaction that closed the offer. */
  closedTxid?: string;
}

export interface PrepareOfferRequest {
  seriesId: string;
  side: ContractSide;
  ownerPubkey: string;
  lots: number;
  minFillLots?: number;
  limitPremiumBps: number;
  /** Accepted start price: the current price plus and minus this. Default 300. */
  priceRangeBps?: number;
  /** Default: 24 hours, or half the contract length when that is shorter. */
  validForSeconds?: number;
  /** "txid:vout" P2PKH coins that pay for the offer. */
  fundingOutpoints: string[];
  changeAddress: string;
}

export interface PreparedOffer {
  terms: OfferTerms;
  address: string;
  /** Coins locked in the offer. What a fill does not use returns to the owner. */
  satoshis: string;
  unsignedTransactionHex: string;
  /** WalletConnect `bch_signTransaction` params (libauth `stringify` JSON). */
  walletConnectRequest: string;
}

export interface TakeOnchainOfferRequest {
  takerPubkey: string;
  lots: number;
  fundingOutpoints: string[];
  changeAddress: string;
}

export interface PreparedOfferSpend {
  offerId: string;
  unsignedTransactionHex: string;
  walletConnectRequest: string;
  /** Take: what the taker's coins pay in total, and the contract that results. */
  takerPaysSatoshis?: string;
  contractAddress?: string;
  startPrice?: number;
}
