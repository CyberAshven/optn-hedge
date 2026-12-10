import { sha256, utf8ToBin } from '@bitauth/libauth';
import type { ContractMode, ContractSide } from './types.js';

/**
 * Standardised series from MATCHING_ENGINE_PLAN.md §2.1. Every order in a
 * series has the same contract shape; the only price is the premium.
 * Values the plan leaves open (hedge low-liquidation, long/short opposite
 * multipliers) are fixed here and must stay in step with crates/optn-match.
 */
export type SeriesProduct = 'HEDGE' | 'LONG_2X' | 'LONG_4X' | 'SHORT_2X';
export type SeriesTenor = '1D' | '7D' | '30D' | '90D';

export interface SeriesProductShape {
  mode: ContractMode;
  lowLiquidationPriceMultiplier: number;
  highLiquidationPriceMultiplier: number;
}

export const SERIES_PRODUCTS: Readonly<Record<SeriesProduct, SeriesProductShape>> = {
  // Short side fixed in the oracle currency; long side 2x.
  HEDGE: { mode: 'hedge', lowLiquidationPriceMultiplier: 0.5, highLiquidationPriceMultiplier: 10 },
  LONG_2X: { mode: 'long', lowLiquidationPriceMultiplier: 0.5, highLiquidationPriceMultiplier: 10 },
  LONG_4X: { mode: 'long', lowLiquidationPriceMultiplier: 0.75, highLiquidationPriceMultiplier: 10 },
  SHORT_2X: { mode: 'short', lowLiquidationPriceMultiplier: 0.5, highLiquidationPriceMultiplier: 2 },
};

export const SERIES_TENOR_SECONDS: Readonly<Record<SeriesTenor, number>> = {
  '1D': 86_400,
  '7D': 604_800,
  '30D': 2_592_000,
  '90D': 7_776_000,
};

/** One lot = this many whole units of the oracle currency (e.g. 10 USD). */
export const SERIES_LOT_CURRENCY_UNITS = 10;

export interface SeriesSpec {
  id: string;
  unitCode: string;
  product: SeriesProduct;
  tenor: SeriesTenor;
  durationInSeconds: number;
  shape: SeriesProductShape;
}

const SERIES_PATTERN = /^([A-Z][A-Z0-9]{1,9})-(HEDGE|LONG_2X|LONG_4X|SHORT_2X)-(1D|7D|30D|90D)$/;

export function parseSeriesId(id: string): SeriesSpec {
  const match = SERIES_PATTERN.exec(id);
  if (!match) {
    throw new Error(`Unknown series id "${id}" (expected e.g. USD-HEDGE-7D).`);
  }
  const product = match[2] as SeriesProduct;
  const tenor = match[3] as SeriesTenor;
  return {
    id,
    unitCode: match[1],
    product,
    tenor,
    durationInSeconds: SERIES_TENOR_SECONDS[tenor],
    shape: SERIES_PRODUCTS[product],
  };
}

export function listSeriesIds(unitCodes: ReadonlyArray<string>): string[] {
  const ids: string[] = [];
  for (const unit of unitCodes) {
    for (const product of Object.keys(SERIES_PRODUCTS) as SeriesProduct[]) {
      for (const tenor of Object.keys(SERIES_TENOR_SECONDS) as SeriesTenor[]) {
        ids.push(`${unit}-${product}-${tenor}`);
      }
    }
  }
  return ids;
}

/** Nominal oracle units for `lots` (oracle units are currency × attestationScaling). */
export function lotsToNominalUnits(lots: number, attestationScaling: number): number {
  return lots * SERIES_LOT_CURRENCY_UNITS * attestationScaling;
}

/** Premium in sats for a fill: `premiumBps` of the contract's nominal value at the start price. */
export function premiumSatoshis(
  nominalUnitsXSatsPerBch: bigint,
  startPrice: bigint,
  premiumBps: number,
): bigint {
  return (nominalUnitsXSatsPerBch / startPrice) * BigInt(premiumBps) / 10_000n;
}

// ---------------------------------------------------------------------------
// Signing digests. Byte-for-byte identical to crates/optn-match/src/digest.rs:
// ASCII tag, then each field as a 4-byte big-endian length and its UTF-8
// bytes; numbers in decimal.

export const ORDER_SIGNING_TAG = 'OPTN-HEDGE-ORDER-V1';
export const CANCEL_SIGNING_TAG = 'OPTN-HEDGE-CANCEL-V1';

export interface OrderTerms {
  id: string;
  seriesId: string;
  side: ContractSide;
  lots: number;
  limitPremiumBps: number;
  traderPubkey: string;
  fundingOutpoints: ReadonlyArray<string>;
}

function encodeFields(tag: string, fields: ReadonlyArray<string>): Uint8Array {
  const parts: Uint8Array[] = [utf8ToBin(tag)];
  for (const field of fields) {
    const bytes = utf8ToBin(field);
    const length = new Uint8Array(4);
    new DataView(length.buffer).setUint32(0, bytes.length, false);
    parts.push(length, bytes);
  }
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

export function orderSigningMessage(order: OrderTerms): Uint8Array {
  return encodeFields(ORDER_SIGNING_TAG, [
    order.id,
    order.seriesId,
    order.side,
    String(order.lots),
    String(order.limitPremiumBps),
    order.traderPubkey,
    String(order.fundingOutpoints.length),
    ...order.fundingOutpoints,
  ]);
}

export function orderSigningDigest(order: OrderTerms): Uint8Array {
  return sha256.hash(orderSigningMessage(order));
}

export function cancelSigningMessage(orderId: string): Uint8Array {
  return encodeFields(CANCEL_SIGNING_TAG, [orderId]);
}

export function cancelSigningDigest(orderId: string): Uint8Array {
  return sha256.hash(cancelSigningMessage(orderId));
}

export const FUNDING_INPUTS_SIGNING_TAG = 'OPTN-HEDGE-FUNDING-INPUTS-V1';

/** What a side signs to commit its coins and change address to a contract's funding. */
export function fundingInputsSigningDigest(args: {
  contractAddress: string;
  side: ContractSide;
  outpoints: ReadonlyArray<string>;
  changeAddress: string;
}): Uint8Array {
  return sha256.hash(
    encodeFields(FUNDING_INPUTS_SIGNING_TAG, [
      args.contractAddress,
      args.side,
      args.changeAddress,
      String(args.outpoints.length),
      ...args.outpoints,
    ]),
  );
}
