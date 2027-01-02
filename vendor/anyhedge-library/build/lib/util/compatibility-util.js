import { SettlementTypeV1, SettlementTypeV2 } from '../interfaces/index.js';
/**
 * Convert ContractDataV1 to a compatible ContractDataV2 format.
 *
 * @remarks
 * This can be used to simplify backwards compatibility with services that need to understand ContractDataV1
 * As opposed to supporting ContractDataV1 explicitly, we can convert V1 to a compatible V2 format for UI display, etc.
 *
 * @param contractDataV1   The V1 ContractData.
 *
 * @returns The ContractDataV1 converted to ContractDataV2 format.
 */
export const castContractDataV1toContractDataV2 = function (contractDataV1) {
    // Extract properties for improved legibility.
    const { address, fees, fundings, parameters, metadata } = contractDataV1;
    // Declare an object to store our ContractDataV1 casted to ContractDataV2.
    const contractDataV2 = {
        // Set the version to V0.12 (The V2 Contract).
        version: 'AnyHedge v0.12 (casted from v0.11)',
        // Set the address to the same as the ContractDataV1 address.
        address: address,
        // Convert the fee data to V2 format.
        fees: fees.map((fee) => ({
            name: fee.name,
            description: fee.description,
            address: fee.address,
            satoshis: BigInt(fee.satoshis),
        })),
        // Convert the parameters to V2 format.
        parameters: {
            oraclePublicKey: parameters.oraclePublicKey,
            lowLiquidationPrice: BigInt(parameters.lowLiquidationPrice),
            highLiquidationPrice: BigInt(parameters.highLiquidationPrice),
            startTimestamp: BigInt(parameters.startTimestamp),
            maturityTimestamp: BigInt(parameters.maturityTimestamp),
            nominalUnitsXSatsPerBch: BigInt(parameters.nominalUnitsXSatsPerBch),
            // NOTE: This is the equivalent of setting isSimpleHedge = 1.
            satsForNominalUnitsAtHighLiquidation: 0n,
            payoutSats: BigInt(parameters.payoutSats),
            shortLockScript: parameters.hedgeLockScript,
            longLockScript: parameters.longLockScript,
            enableMutualRedemption: BigInt(parameters.enableMutualRedemption),
            shortMutualRedeemPublicKey: parameters.hedgeMutualRedeemPublicKey,
            longMutualRedeemPublicKey: parameters.longMutualRedeemPublicKey,
        },
        // Convert the metadata to V2 format.
        metadata: {
            takerSide: metadata.takerSide === 'hedge' ? 'short' : 'long',
            makerSide: metadata.makerSide === 'hedge' ? 'short' : 'long',
            shortPayoutAddress: metadata.hedgePayoutAddress,
            longPayoutAddress: metadata.longPayoutAddress,
            startingOracleMessage: metadata.startingOracleMessage,
            startingOracleSignature: metadata.startingOracleSignature,
            startPrice: BigInt(metadata.startPrice),
            durationInSeconds: BigInt(metadata.durationInSeconds),
            nominalUnits: metadata.nominalUnits,
            lowLiquidationPriceMultiplier: metadata.lowLiquidationPriceMultiplier,
            highLiquidationPriceMultiplier: metadata.highLiquidationPriceMultiplier,
            shortInputInOracleUnits: metadata.hedgeInputInOracleUnits,
            longInputInOracleUnits: metadata.longInputInOracleUnits,
            shortInputInSatoshis: BigInt(metadata.hedgeInputInSatoshis),
            longInputInSatoshis: BigInt(metadata.longInputInSatoshis),
            minerCostInSatoshis: BigInt(metadata.minerCostInSatoshis),
            isSimpleHedge: 1n,
        },
        // Convert the fundings to V2 format.
        fundings: fundings.map((funding) => {
            // Declare variable to store the settlement (if any).
            let settlement;
            // If there is a settlement for this funding...
            if (funding.settlement) {
                // Declare variable to store the converted settlement type.
                let settlementType;
                // Convert the settlementType to its V2 form.
                switch (funding.settlement.settlementType) {
                    case SettlementTypeV1.LIQUIDATION:
                        settlementType = SettlementTypeV2.LIQUIDATION;
                        break;
                    case SettlementTypeV1.MATURATION:
                        settlementType = SettlementTypeV2.MATURATION;
                        break;
                    case SettlementTypeV1.MUTUAL:
                        settlementType = SettlementTypeV2.MUTUAL;
                        break;
                    default:
                        throw new Error(`Invalid SettlementType while converting ContractDataV1 to ContractDataV2: ${funding.settlement.settlementType}`);
                }
                // Set the settlement information for V2.
                settlement = {
                    settlementType,
                    settlementMessage: funding.settlement.settlementMessage,
                    settlementPrice: BigInt(funding.settlement.settlementPrice),
                    settlementSignature: funding.settlement.settlementSignature,
                    settlementTransactionHash: funding.settlement.settlementTransactionHash,
                    previousMessage: funding.settlement.previousMessage,
                    previousSignature: funding.settlement.previousSignature,
                    shortPayoutInSatoshis: BigInt(funding.settlement.hedgePayoutInSatoshis),
                    longPayoutInSatoshis: BigInt(funding.settlement.longPayoutInSatoshis),
                };
            }
            // Return the transformed funding.
            return {
                fundingTransactionHash: funding.fundingTransactionHash,
                fundingOutputIndex: BigInt(funding.fundingOutputIndex),
                fundingSatoshis: BigInt(funding.fundingSatoshis),
                settlement,
            };
        }),
    };
    // Return the ContractData in V2 format.
    return contractDataV2;
};
//# sourceMappingURL=compatibility-util.js.map