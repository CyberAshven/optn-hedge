import type { ContractSide } from './types.js';

/** JSON shapes of crates/optn-match (camelCase). */
export interface EngineOrder {
  id: string;
  seriesId: string;
  side: ContractSide;
  lots: number;
  limitPremiumBps: number;
  traderPubkey: string;
  receivedAtMs: number;
  seq: number;
  fundingOutpoints: string[];
  signature: string;
}

export interface EngineCancel {
  orderId: string;
  receivedAtMs: number;
}

export interface EngineBatchInput {
  seriesId: string;
  openOracleSequence: number;
  clearingOracleSequence: number;
  clearingOracleTimestamp: number;
  clearingOracleMessageHex: string;
  previousClearingPremiumBps: number | null;
  orders: EngineOrder[];
  cancels: EngineCancel[];
}

export interface EngineFill {
  shortOrderId: string;
  longOrderId: string;
  shortTraderPubkey: string;
  longTraderPubkey: string;
  lots: number;
  premiumBps: number;
}

export type EngineRejectReason =
  | 'wrongSeries'
  | 'receivedAfterClearingTick'
  | 'cancelled'
  | 'selfTrade'
  | 'duplicateId'
  | 'duplicateSeq'
  | 'invalidField'
  | 'fundingOutpointReused'
  | 'lotsOverflow';

export interface EngineBatchResult {
  seriesId: string;
  clearingOracleSequence: number;
  clearingOracleMessageHex: string;
  clearingPremiumBps: number | null;
  matchedLots: number;
  fills: EngineFill[];
  remaining: Array<{ orderId: string; lots: number }>;
  rejected: Array<{ orderId: string; reason: EngineRejectReason }>;
  inputHash: string;
  resultHash: string;
}

export type SeriesOrderStatus = 'open' | 'filled' | 'cancelled' | 'rejected';

/** An order as stored and returned by the server. */
export interface SeriesOrder extends EngineOrder {
  status: SeriesOrderStatus;
  remainingLots: number;
  filledLots: number;
  rejectReason?: string;
  contractAddresses: string[];
}

export interface SubmitOrderRequest {
  id: string;
  seriesId: string;
  side: ContractSide;
  lots: number;
  limitPremiumBps: number;
  traderPubkey: string;
  fundingOutpoints: string[];
  /** Over orderSigningDigest(): hex Schnorr/DER, or base64 signed message of the digest hex. */
  signature: string;
}

/** Published transcript of one cleared batch; anyone can re-run `input` through optn-match. */
export interface BatchRecord {
  id: string;
  seriesId: string;
  oraclePublicKey: string;
  clearingOracleSignatureHex: string;
  input: EngineBatchInput;
  result: EngineBatchResult;
  contractAddresses: string[];
  /** Fills whose contract could not be compiled; their lots went back to both orders. */
  failedFills: Array<{ index: number; error: string }>;
  clearedAtMs: number;
}

export interface SeriesBookLevel {
  premiumBps: number;
  lots: number;
}

export interface SeriesSummaryDto {
  id: string;
  unitCode: string;
  product: string;
  tenor: string;
  oraclePublicKey: string;
  lotCurrencyUnits: number;
  shortLevels: SeriesBookLevel[];
  longLevels: SeriesBookLevel[];
  lastClearingPremiumBps: number | null;
  lastClearedAtMs: number | null;
}
