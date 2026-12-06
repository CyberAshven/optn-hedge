import type { ContractSide, ContractFee } from './index.js';
import type { ContractCreationParametersV2 } from './versions/v2/index.js';
import type { SettlementServiceConfiguration } from './settlement-service.js';
import type { OracleRelayConfiguration } from './oracle-relay.js';
import type { SignedTransactionProposal } from './mutual-redemption.js';
export interface LiquidityConstraints {
    /** The smallest pre-approved contract size in nominal units according to the oracle */
    minimumNominalUnits: number;
    /** The largest pre-approved contract size in nominal units according to the oracle */
    maximumNominalUnits: number;
    /** The shortest pre-approved contract duration in seconds */
    minimumDurationInSeconds: number;
    /** The longest pre-approved contract duration in seconds */
    maximumDurationInSeconds: number;
    /** The lowest pre-approved low liquidation multiplier, determines minimum long leverage */
    minimumLowLiquidationPriceMultiplier: number;
    /** The highest pre-approved low liquidation multiplier, determines maximum long leverage */
    maximumLowLiquidationPriceMultiplier: number;
    /** The lowest pre-approved high liquidation multiplier, determines maximum short leverage */
    minimumHighLiquidationPriceMultiplier: number;
    /** The highest pre-approved high liquidation multiplier, determines minimum short leverage */
    maximumHighLiquidationPriceMultiplier: number;
    /** The high liquidation price multiplier required for simple hedges. */
    hedgeFixedHighLiquidationPriceMultiplier: number;
}
export interface LiquidityConstraintsPerOracle {
    [oraclePublicKey: string]: LiquidityConstraints;
}
export interface ServiceInformationFromLiquidityProvider {
    settlementService: SettlementServiceConfiguration;
    oracleRelay: OracleRelayConfiguration;
    liquidityParameters: LiquidityConstraintsPerOracle;
}
export interface RequestForPayoutDetailsToLiquidityProvider {
    /** The oracle public key used to identify which liquidity provider pool to request payout details for. */
    oraclePublicKey: string;
    /** The side of the pool (short or long) used to identify which liquidity provider pool to request payout details for. */
    poolSide: ContractSide;
}
export interface PayoutDetailsFromLiquidityProvider {
    /** Public key for mutual redemptions for the liquidity pool, as a hex-encoded string */
    liquidityProvidersMutualRedemptionPublicKey: string;
    /** Payout address where the liquidity provider wants the contract to send funds when settled, as a hex-encoded string */
    liquidityProvidersPayoutAddress: string;
    /** The current limit of liquidity that the liquidity provider is willing to use for this contract position. */
    availableLiquidityInSatoshis: bigint;
}
export interface ContractProposalToLiquidityProvider {
    /** The desired contract parameters to propose to the liquidity provider */
    contractCreationParameters: ContractCreationParametersV2;
    /** Optional service fees from the contract proposer. */
    fees?: Array<ContractFee>;
}
export interface LiquidityFees {
    /** The fee that will be charged by the Liquidity Provider, in satoshis. */
    liquidityProviderFeeInSatoshis: bigint;
    /** The timestamp at which point the liqudity provider would prefer to renegotiate the terms. */
    renegotiateAfterTimestamp: bigint;
}
export interface LiquidityLimit {
    /** The current limit of liquidity that the liquidity provider is willing to use for this contract position. */
    availableLiquidityInSatoshis: bigint;
}
export type ContractProposalResponseFromLiquidityProvider = LiquidityFees | LiquidityLimit;
export interface BaseFundingOfferToLiquidityProvider {
    /** The address of the contract. */
    contractAddress: string;
    /** The transaction hash of the Outpoint (UTXO) being spent. */
    outpointTransactionHash: string;
    /** The index of the Outpoint (UTXO) being spent. */
    outpointIndex: number;
    /** The satoshis locked in the Outpoint (UTXO). */
    satoshis: bigint;
    /** The position being taken (short or long) in this proposal. */
    takerSide?: ContractSide;
    /** Array of raw transactions that the outpoint depends upon, as hex-encoded strings. */
    dependencyTransactions: string[];
}
export interface FundingOfferToLiquidityProviderP2PKH extends BaseFundingOfferToLiquidityProvider {
    /** The signature to provide to the Liquidity Provider so that the Contract can be funded. */
    signature: string;
    /** The public key that corresponds to the signature. */
    publicKey: string;
}
export interface FundingOfferToLiquidityProviderRaw extends BaseFundingOfferToLiquidityProvider {
    /** The raw Unlocking Script (as hexadecimal). */
    unlockingScript: string;
}
export type FundingOfferToLiquidityProvider = FundingOfferToLiquidityProviderP2PKH | FundingOfferToLiquidityProviderRaw;
export interface CompletedFundingFromLiquidityProvider {
    /** The transaction has of the broadcasted funding transaction. */
    fundingTransactionHash: string;
}
export interface EarlySettlementRequestToLiquidityProvider {
    /** The address of the contract. */
    contractAddress: string;
    /** Oracle message used as the settlement point for the contract. */
    settlementOracleMessage: string;
    /** Oracle signature for the message used as the settlement point for the contract. */
    settlementOracleSignature: string;
}
export interface EarlySettlementResponseFromLiquidityProvider {
    /** The price used for settlement calculation. */
    settlementPrice: bigint;
    /** The fee that will be charged by the Liquidity Provider, in satoshis. */
    settlementFeeInSatoshis: bigint;
    /** The timestamp at which point the liqudity provider would prefer to renegotiate the terms. */
    renegotiateAfterTimestamp: bigint;
}
export interface EarlySettlementOfferToLiquidityProvider {
    /** The address of the contract. */
    contractAddress: string;
    /** The partially signed early settlement proposal. */
    takerEarlySettlementProposal: SignedTransactionProposal;
}
export interface CompletedSettlementFromLiquidityProvider {
    /** The transaction has of the broadcasted settlement transaction. */
    settlementTransactionHash: string;
}
//# sourceMappingURL=liquidity-provider.d.ts.map