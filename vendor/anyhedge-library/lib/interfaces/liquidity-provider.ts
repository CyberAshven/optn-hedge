import type { ContractSide, ContractFee } from './index.js';
import type { ContractCreationParametersV2 } from './versions/v2/index.js';
import type { SettlementServiceConfiguration } from './settlement-service.js';
import type { OracleRelayConfiguration } from './oracle-relay.js';
import type { SignedTransactionProposal } from './mutual-redemption.js';

export interface LiquidityConstraints
{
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

export interface LiquidityConstraintsPerOracle
{
	[oraclePublicKey: string]: LiquidityConstraints;
}

/*
 * Interface used for the /api/v2/liquidityServiceInformation GET response.
 */
export interface ServiceInformationFromLiquidityProvider
{
	/* Contact information for the settlement service that this liquidity provider uses. */
	settlementService: SettlementServiceConfiguration;

	/* Contact information for the oracle relay service that this liquidity provider uses. */
	oracleRelay: OracleRelayConfiguration;

	/* Parameters determining what contract positions this liquidity provider is interested in. */
	liquidityParameters: LiquidityConstraintsPerOracle;
}

/*
 * Interface used for the /api/v2/prepareContractPosition POST request.
 */
export interface RequestForPayoutDetailsToLiquidityProvider
{
	/** The oracle public key used to identify which liquidity provider pool to request payout details for. */
	oraclePublicKey: string;

	/** The side of the pool (short or long) used to identify which liquidity provider pool to request payout details for. */
	poolSide: ContractSide;
}

/*
 * Interface used for the /api/v2/prepareContractPosition POST response.
 */
export interface PayoutDetailsFromLiquidityProvider
{
	/** Public key for mutual redemptions for the liquidity pool, as a hex-encoded string */
	liquidityProvidersMutualRedemptionPublicKey: string;

	/** Payout address where the liquidity provider wants the contract to send funds when settled, as a hex-encoded string */
	liquidityProvidersPayoutAddress: string;

	/** The current limit of liquidity that the liquidity provider is willing to use for this contract position. */
	availableLiquidityInSatoshis: bigint;
}

/*
 * Interface used for the /api/v2/proposeContract POST request.
 */
export interface ContractProposalToLiquidityProvider
{
	/** The desired contract parameters to propose to the liquidity provider */
	contractCreationParameters: ContractCreationParametersV2;

	/** Optional service fees from the contract proposer. */
	fees?: Array<ContractFee>;
}

// This response is sent with a 200 code as a response to the contract proposal to indicate that the liquidity provider needs a fee to continue.
export interface LiquidityFees
{
	/** The fee that will be charged by the Liquidity Provider, in satoshis. */
	liquidityProviderFeeInSatoshis: bigint;

	/** The timestamp at which point the liqudity provider would prefer to renegotiate the terms. */
	renegotiateAfterTimestamp: bigint;
}

// This response is sent with a 400 code as a response to the contract proposal to indicate that there is not enough liquidity available for the proposed position.
export interface LiquidityLimit
{
	/** The current limit of liquidity that the liquidity provider is willing to use for this contract position. */
	availableLiquidityInSatoshis: bigint;
}

/*
 * Interface used for the /api/v2/proposeContract POST response.
 */
export type ContractProposalResponseFromLiquidityProvider = LiquidityFees | LiquidityLimit;

/*
 * Interface used for the /api/v2/fundContract POST request.
 *
 * NOTE: the outpoint provided (transaction hash, index and satoshis) by the user
 *       will be validated when a funding transaction is broadcasted to the network.
 */
export interface BaseFundingOfferToLiquidityProvider
{
	/** The address of the contract. */
	contractAddress: string;

	/** The transaction hash of the Outpoint (UTXO) being spent. */
	outpointTransactionHash: string;

	/** The index of the Outpoint (UTXO) being spent. */
	outpointIndex: number;

	/** The satoshis locked in the Outpoint (UTXO). */
	satoshis: bigint;

	// NOTE: taker side is optional for now, and will be removed in the future.
	/** The position being taken (short or long) in this proposal. */
	takerSide?: ContractSide;

	/** Array of raw transactions that the outpoint depends upon, as hex-encoded strings. */
	dependencyTransactions: string[];
}

export interface FundingOfferToLiquidityProviderP2PKH extends BaseFundingOfferToLiquidityProvider
{
	/** The signature to provide to the Liquidity Provider so that the Contract can be funded. */
	signature: string;

	/** The public key that corresponds to the signature. */
	publicKey: string;
}

export interface FundingOfferToLiquidityProviderRaw extends BaseFundingOfferToLiquidityProvider
{
	/** The raw Unlocking Script (as hexadecimal). */
	unlockingScript: string;
}

export type FundingOfferToLiquidityProvider = FundingOfferToLiquidityProviderP2PKH | FundingOfferToLiquidityProviderRaw;

/*
 * Interface used for the /api/v2/fundContract POST response.
 */
export interface CompletedFundingFromLiquidityProvider
{
	/** The transaction has of the broadcasted funding transaction. */
	fundingTransactionHash: string;
}

/*
 * Interface used for the /api/v2/requestEarlySettlement POST request.
 */
export interface EarlySettlementRequestToLiquidityProvider
{
	/** The address of the contract. */
	contractAddress: string;

	/** Oracle message used as the settlement point for the contract. */
	settlementOracleMessage: string;

	/** Oracle signature for the message used as the settlement point for the contract. */
	settlementOracleSignature: string;
}

/*
 * Interface used for the /api/v2/requestEarlySettlement POST response.
 */
export interface EarlySettlementResponseFromLiquidityProvider
{
	/** The price used for settlement calculation. */
	settlementPrice: bigint;

	/** The fee that will be charged by the Liquidity Provider, in satoshis. */
	settlementFeeInSatoshis: bigint;

	/** The timestamp at which point the liqudity provider would prefer to renegotiate the terms. */
	renegotiateAfterTimestamp: bigint;
}

/*
 * Interface used for the /api/v2/settleContractEarly POST request.
 */
export interface EarlySettlementOfferToLiquidityProvider
{
	/** The address of the contract. */
	contractAddress: string;

	/** The partially signed early settlement proposal. */
	takerEarlySettlementProposal: SignedTransactionProposal;
}

/*
 * Interface used for the /api/v2/settleContractEarly POST response.
 */
export interface CompletedSettlementFromLiquidityProvider
{
	/** The transaction has of the broadcasted settlement transaction. */
	settlementTransactionHash: string;
}
