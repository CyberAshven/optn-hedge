// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

/** What the server's API takes and answers (`crates/optn-server`). */

/** Supported trading modes in the OPTN Hedge UI and orderbook. */
export type ContractMode = 'hedge' | 'long' | 'short';

/** Underlying AnyHedge v0.12 contract side. */
export type ContractSide = 'short' | 'long';

export interface OracleCatalogEntry {
  publicKey: string;
  unitCode: string;
  unitName: string;
  pairLabel: string;
  attestationScaling: number;
  attestationPeriodMs: number;
  minimumNominalUnits: number;
  maximumNominalUnits: number;
  minimumDurationInSeconds: number;
  maximumDurationInSeconds: number;
  minimumLowLiquidationPriceMultiplier: number;
  maximumLowLiquidationPriceMultiplier: number;
  minimumHighLiquidationPriceMultiplier: number;
  maximumHighLiquidationPriceMultiplier: number;
  hedgeFixedHighLiquidationPriceMultiplier: number;
  endingTimestamp: number;
}

export interface OracleRelayStatusDto {
  primaryUrl: string | null;
  fallbackUrl: string | null;
  activeSource: 'primary' | 'backup' | 'fallback' | 'none';
  primaryHealthy: boolean;
  fallbackHealthy: boolean;
  lastFailoverAt: number | null;
  lastError: string | null;
}

export interface OraclePriceTick {
  publicKey: string;
  unitCode: string;
  unitName: string;
  pairLabel: string;
  attestationScaling: number;
  messageTimestamp: number;
  messageSequence: number;
  priceSequence: number;
  priceValue: number;
  humanPrice: number;
  rawMessageHex: string;
  signatureHex: string;
  previousMessageHex?: string;
  previousSignatureHex?: string;
  fetchedAtMs: number;
}

export interface FeeOutputDto {
  id: string;
  name: string;
  description: string;
  /** Known to the server only; its responses leave it out. */
  address: string;
  satoshis: string;
}

export interface FeeConfigSummaryDto {
  bps: string;
  feeMultiplier: number;
  maxUsd: number;
  maxSatoshis: string;
  dustLimitSatoshis: string;
  feeEnabled: boolean;
}

export interface PayoutCurvePoint {
  priceValue: number;
  humanPrice: number;
  shortPayoutSats: string;
  longPayoutSats: string;
  shortPayoutBch: number;
  longPayoutBch: number;
}

export interface SimulationRequest {
  oraclePublicKey: string;
  mode: ContractMode;
  side: ContractSide;
  /** Desired collateral put up by the user side, in satoshis (stringified bigint) or BCH. */
  collateralBch: number;
  /** Low liquidation price multiplier (e.g. 0.75 for 25% drop protection / 4x long). */
  lowLiquidationPriceMultiplier: number;
  /** High liquidation price multiplier (e.g. 10 for simple hedge, or 1.25 for 5x short). */
  highLiquidationPriceMultiplier: number;
  durationInSeconds: number;
  makerPremiumBps?: number;
  startPriceOverride?: number;
}

export interface SimulationResponse {
  oraclePublicKey: string;
  unitCode: string;
  mode: ContractMode;
  side: ContractSide;
  startPrice: number;
  humanStartPrice: number;
  nominalUnits: number;
  lowLiquidationPrice: number;
  highLiquidationPrice: number;
  humanLowLiquidationPrice: number;
  humanHighLiquidationPrice: number;
  shortLeverage: number;
  longLeverage: number;
  shortInputSatoshis: string;
  longInputSatoshis: string;
  totalCollateralSatoshis: string;
  estimatedMinerCostSatoshis: string;
  makerPremiumSatoshis: string;
  totalDevFeeSatoshis: string;
  devFeeOutputs: FeeOutputDto[];
  payoutCurve: PayoutCurvePoint[];
}

export type OfferStatus = 'open' | 'matched' | 'cancelled' | 'expired';

export interface CreateOfferRequest {
  oraclePublicKey: string;
  makerSide: ContractSide;
  mode: ContractMode;
  makerAddress: string;
  makerMutualRedeemPublicKey: string;
  collateralBch: number;
  lowLiquidationPriceMultiplier: number;
  highLiquidationPriceMultiplier: number;
  durationInSeconds: number;
  makerPremiumBps?: number;
  enableMutualRedemption?: boolean;
  expiresInSeconds?: number;
}

export interface P2POffer {
  id: string;
  oraclePublicKey: string;
  unitCode: string;
  makerSide: ContractSide;
  takerSide: ContractSide;
  mode: ContractMode;
  makerAddress: string;
  makerMutualRedeemPublicKey: string;
  collateralBch: number;
  lowLiquidationPriceMultiplier: number;
  highLiquidationPriceMultiplier: number;
  durationInSeconds: number;
  makerPremiumBps: number;
  enableMutualRedemption: boolean;
  status: OfferStatus;
  createdAt: number;
  expiresAt: number;
  matchedContractAddress?: string;
}

/** Estimates are null when no signed oracle price is available yet. */
export interface EnrichedP2POffer extends P2POffer {
  estimatedStartPrice: number | null;
  estimatedHumanStartPrice: number | null;
  estimatedNominalUnits: number | null;
  estimatedMakerInputSatoshis: string | null;
  estimatedTakerInputSatoshis: string | null;
  estimatedTotalDevFeeSatoshis: string | null;
  devFeeOutputs: FeeOutputDto[];
}

export interface TakeOfferRequest {
  takerAddress: string;
  takerMutualRedeemPublicKey: string;
}

export type ContractLifecycleStatus =
  | 'awaiting_funding'
  | 'funded'
  | 'settlement_ready'
  | 'settled'
  /** Never funded: a side missed its funding deadline or the price moved too far. */
  | 'voided';

export interface FundingSideInput {
  txid: string;
  vout: number;
  satoshis: string;
  lockingBytecodeHex: string;
}

export interface FundingSideState {
  inputs: FundingSideInput[];
  changeAddress: string;
  submittedAtMs: number;
  /** The signed copy itself stays on the server. */
  signed?: boolean;
}

/** Two-party funding of one contract in a single transaction. */
export interface FundingSessionState {
  status: 'collecting_inputs' | 'collecting_signatures' | 'broadcast' | 'failed';
  inputsDeadlineMs: number;
  signingDeadlineMs?: number;
  short?: FundingSideState;
  long?: FundingSideState;
  unsignedTransactionHex?: string;
  /** WalletConnect `bch_signTransaction` params per side (libauth `stringify` JSON). */
  walletConnectRequests?: { short: string; long: string };
  fundingTxId?: string;
  error?: string;
  /** Side that missed a deadline, if any. */
  defaultedSide?: ContractSide;
}

export interface SubmitFundingInputsRequest {
  side: ContractSide;
  /** "txid:vout" list of P2PKH coins the side's wallet will sign. */
  outpoints: string[];
  changeAddress: string;
  /** By the side's key, over the contract address, the side, the change address and the coins. */
  signature: string;
}

export interface SubmitFundingSignatureRequest {
  side: ContractSide;
  /** `signedTransaction` from the wallet's bch_signTransaction response. */
  signedTransactionHex: string;
}

/**
 * `early_maturation`: pay out as if the contract matured now at `settlementPrice`.
 * `refund`: return each side's original contract input.
 */
export type MutualCloseKind = 'early_maturation' | 'refund';

/** A mutual early close: one fixed transaction both mutual-redeem keys must sign. */
export interface MutualCloseState {
  status: 'collecting_signatures' | 'broadcast' | 'failed';
  kind: MutualCloseKind;
  /** Oracle-scaled price used for `early_maturation`. */
  settlementPrice?: string;
  shortPayoutSatoshis: string;
  longPayoutSatoshis: string;
  unsignedTransactionHex: string;
  /** WalletConnect `bch_signTransaction` params per side (libauth `stringify` JSON). */
  walletConnectRequests: { short: string; long: string };
  proposedBy: ContractSide;
  proposedAtMs: number;
  expiresAtMs: number;
  shortSigned: boolean;
  longSigned: boolean;
  txId?: string;
  error?: string;
}

export interface SubmitMutualCloseRequest {
  side: ContractSide;
  /** Set to propose new terms; omit to sign the open proposal. */
  kind?: MutualCloseKind;
  /** For `early_maturation`; defaults to the oracle's latest price. */
  settlementPrice?: string;
  /** A 65-byte Schnorr signature over the close tx (CLI/WIF holders)... */
  signatureHex?: string;
  /** ...or the wallet's `signedTransaction` from bch_signTransaction. */
  signedTransactionHex?: string;
}

export interface SettlementEvaluation {
  ready: boolean;
  reason: 'pending' | 'liquidation' | 'maturation';
  checkedAtMs: number;
  oraclePriceValue?: number;
  oracleTimestamp?: number;
  settlementMessageHex?: string;
  settlementSignatureHex?: string;
  previousMessageHex?: string;
  previousSignatureHex?: string;
  shortPayoutSatoshis?: string;
  longPayoutSatoshis?: string;
}

/** `external`: the contract UTXO was spent by someone else (e.g. the counterparty). */
export type SettlementType = 'liquidation' | 'maturation' | 'mutual' | 'external';

export interface ContractSettlement {
  fundingTxId: string;
  settlementTxId: string;
  settlementType: SettlementType;
  settledAtMs: number;
}

export interface MatchedContract {
  contractAddress: string;
  offerId: string;
  oraclePublicKey: string;
  unitCode: string;
  mode: ContractMode;
  makerSide: ContractSide;
  takerSide: ContractSide;
  shortPayoutAddress: string;
  longPayoutAddress: string;
  shortMutualRedeemPublicKey: string;
  longMutualRedeemPublicKey: string;
  enableMutualRedemption: boolean;
  isSimpleHedge: boolean;
  startTimestamp: string;
  maturityTimestamp: string;
  startPrice: string;
  humanStartPrice: number;
  lowLiquidationPrice: string;
  highLiquidationPrice: string;
  nominalUnits: number;
  nominalUnitsXSatsPerBch: string;
  satsForNominalUnitsAtHighLiquidation: string;
  payoutSats: string;
  shortInputSatoshis: string;
  longInputSatoshis: string;
  minerCostInSatoshis: string;
  makerPremiumBps: number;
  makerPremiumSatoshis: string;
  shortRequiredFundingSatoshis: string;
  longRequiredFundingSatoshis: string;
  devFeeOutputs: FeeOutputDto[];
  totalDevFeeSatoshis: string;
  startingOracleMessage: string;
  startingOracleSignature: string;
  status: ContractLifecycleStatus;
  createdAt: number;
  fundingTxId?: string;
  fundingOutputIndex?: number;
  fundingSatoshis?: string;
  /** Set once the funding tx was checked on-chain (exact contract output + fee outputs). */
  fundingVerifiedAtMs?: number;
  /** Block height of the funding tx; 0 while unconfirmed. */
  fundingHeight?: number;
  /** Last reason an on-chain funding candidate was rejected. */
  fundingIssue?: string;
  /** Full AnyHedge ContractData in the library's extended-JSON encoding. */
  contractDataJson?: string;
  /** Oracle priceSequence the settlement scan resumes from. */
  settlementScanSequence?: number;
  settlementEvaluation?: SettlementEvaluation;
  settlementTxId?: string;
  settlementType?: SettlementType;
  settlementError?: string;
  settledAtMs?: number;
  /**
   * Coins of this same contract that were paid out before the current one. The same two parties who fill the same
   * size twice at one price share a contract address.
   */
  earlierSettlements?: ContractSettlement[];
  /** Set for contracts created by the batch auction. */
  batchId?: string;
  seriesId?: string;
  shortOrderId?: string;
  longOrderId?: string;
  premiumBps?: number;
  fundingSession?: FundingSessionState;
  /** Open or finished mutual early close (both parties sign the covenant's mutualRedeem path). */
  mutualClose?: MutualCloseState;
}

/** Where Chainlink's price was read. */
type Way = 'bnb-chain' | 'bitcoin-cash';

/** Independent check of the start price; `unverified` means no fresh reference was available. */
export interface PriceGuardStatusDto {
  enabled: boolean;
  status: 'agrees' | 'deviates' | 'unverified';
  /** Chainlink's price, while it is fresh. */
  referencePriceUsd: number | null;
  referenceUpdatedAtMs: number | null;
  referenceWay: Way | null;
  maxDeviationBps: number;
}

/** An order as stored and returned by the server. */
export interface SeriesOrder {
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
  status: 'open' | 'filled' | 'cancelled' | 'rejected';
  remainingLots: number;
  filledLots: number;
  rejectReason?: string;
  contractAddresses: string[];
}

/** An order as its trader signs it. */
export type NewOrder = Pick<
  SeriesOrder,
  'id' | 'seriesId' | 'side' | 'lots' | 'limitPremiumBps' | 'traderPubkey' | 'fundingOutpoints'
>;

/** Published transcript of one cleared batch; anyone can run it through `crates/optn-match` again. */
export interface BatchRecord {
  id: string;
  seriesId: string;
  result: { clearingPremiumBps: number | null; matchedLots: number; inputHash: string };
  contractAddresses: string[];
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

export type OnchainOfferStatus =
  | 'open'
  | 'filled'
  | 'cancelled'
  | 'refunded'
  /** The funding transaction disappeared from the chain before it confirmed. */
  | 'dropped';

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
  fills: Array<{
    txid: string;
    contractAddress: string;
    lots: number;
    startPrice: number;
    premiumBps: number;
    filledAtMs: number;
  }>;
  /** Transaction that closed the offer. */
  closedTxid?: string;
}

export interface TakeOnchainOfferRequest {
  takerPubkey: string;
  lots: number;
  fundingOutpoints: string[];
  changeAddress: string;
}

/** What an offer of the order book says BCH costs on a later day. It is only shown; `docs/market.md` has the details. */
interface MarketQuote {
  /** Dollars for one BCH. */
  price: number;
  /** So much BCH is on offer at this price or a better one. */
  satoshis: string;
  /** What is paid at the start, in hundredths of a percent. The price has it in it. */
  premiumBps: number;
}

export interface HedgeQuote extends MarketQuote {
  place: 'auction' | 'offers';
}

export interface OptionQuote extends MarketQuote {
  strike: number;
  expiry: number;
}

/** The best prices of one end date. A side that nobody offers is `null`. */
interface MarketBook<Quote> {
  sell: Quote | null;
  buy: Quote | null;
  spread: number | null;
  middle: number | null;
}

export interface HedgeMarket extends MarketBook<HedgeQuote> {
  seriesId: string;
  unitCode: string;
  days: number;
  /** Why no contract can start now. */
  paused?: string;
  last?: { premiumBps: number; atMs: number };
}

export interface OptionMarket extends MarketBook<OptionQuote> {
  /** The dollar token that the strike is in. Each one has a market of its own. */
  category: string;
  symbol: string;
  /** The day in UTC on which these options end, in unix seconds. */
  day: number;
  last?: { kind: 'call' | 'put'; price: number; atMs: number };
}

export interface SpotQuote extends Omit<MarketQuote, 'premiumBps'> {
  orderId: string;
}

/** What people sell and buy BCH at right now, with the fee in the prices. */
export interface SpotMarket extends MarketBook<SpotQuote> {
  category: string;
  symbol: string;
  last?: { deal: 'sell' | 'buy'; price: number; atMs: number };
}

interface PriceAt {
  price: number;
  atMs: number;
}

export interface MarketSummary {
  network: 'mainnet' | 'chipnet';
  asOfMs: number;
  oracle: PriceAt | null;
  chainlink: (PriceAt & { way: Way }) | null;
  hedges: HedgeMarket[];
  options: OptionMarket[];
  /** A server from before there were spot orders leaves it out. */
  spot?: SpotMarket[];
}
