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
  | 'settled';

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
  /** `external`: the contract UTXO was spent by someone else (e.g. the counterparty). */
  settlementType?: 'liquidation' | 'maturation' | 'external';
  settlementError?: string;
  settledAtMs?: number;
}

export interface RegisterFundingRequest {
  fundingTxId: string;
  fundingOutputIndex: number;
  fundingSatoshis: string;
}
