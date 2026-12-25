import type { Agreement, DirectTerms } from '../core/core';
import { kept } from '../network';
import type { ContractSide, MatchedContract } from '../types';

/**
 * What this browser remembers about the orders it placed and the offers it made or took: enough to cancel an order, and
 * to compare a contract with what was agreed. A contract comes from the server, and the server can be wrong.
 */

export interface LocalOrderRecord {
  orderId: string;
  seriesId: string;
  side: ContractSide;
  lots: number;
  limitPremiumBps: number;
  publicKey: string;
  /** Outpoints. */
  coins: string[];
  placedAtMs: number;
}

/** An offer with free terms, of this browser or of somebody else. */
export interface LocalOfferRecord {
  offerId: string;
  /** The own one. */
  side: ContractSide;
  publicKey: string;
  terms: DirectTerms;
}

export interface OwnRecords {
  orders: Record<string, LocalOrderRecord>;
  offers: Record<string, LocalOfferRecord>;
}

const ORDERS_KEY = 'optn_hedge_auction_orders_v2';
const OFFERS_KEY = 'optn_hedge_direct_offers_v1';

function load<T>(key: string): Record<string, T> {
  try {
    return JSON.parse(localStorage.getItem(kept(key)) ?? '{}') as Record<string, T>;
  } catch {
    return {};
  }
}

const save = <T>(key: string, id: string, record: T): void =>
  localStorage.setItem(kept(key), JSON.stringify({ ...load<T>(key), [id]: record }));

export const loadRecords = (): OwnRecords => ({ orders: load(ORDERS_KEY), offers: load(OFFERS_KEY) });

export const saveOrderRecord = (record: LocalOrderRecord): void => save(ORDERS_KEY, record.orderId, record);

export function forgetOrderRecord(orderId: string): void {
  const { [orderId]: _, ...others } = load<LocalOrderRecord>(ORDERS_KEY);
  localStorage.setItem(kept(ORDERS_KEY), JSON.stringify(others));
}

/** The orders of this browser, the newest first. The page asks the server for each of them, so there is an end to it. */
export const newestOrders = (count = 20): LocalOrderRecord[] =>
  Object.values(load<LocalOrderRecord>(ORDERS_KEY))
    .sort((a, b) => b.placedAtMs - a.placedAtMs)
    .slice(0, count);

export const saveOfferRecord = (record: LocalOfferRecord): void => save(OFFERS_KEY, record.offerId, record);

/** The part of this browser in a contract. */
export interface OwnPart {
  side: ContractSide;
  publicKey: string;
  /** What it agreed to before the contract was made. */
  agreed: Agreement;
  /** Outpoints of the coins it promised with an order. An offer with free terms promises none. */
  coins?: string[];
}

export function myPart(
  { shortOrderId, longOrderId, offerId }: MatchedContract,
  { orders, offers }: OwnRecords,
): OwnPart | undefined {
  const order = orders[shortOrderId ?? ''] ?? orders[longOrderId ?? ''];
  if (order) {
    const { side, publicKey, coins, seriesId, lots, limitPremiumBps } = order;
    return { side, publicKey, coins, agreed: { order: { seriesId, lots, limitPremiumBps } } };
  }
  const offer = offers[offerId];
  return offer && { side: offer.side, publicKey: offer.publicKey, agreed: { offer: offer.terms } };
}
