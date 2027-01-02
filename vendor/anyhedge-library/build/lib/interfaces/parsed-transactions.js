import { SettlementType } from './contract-data.js';
// Determine if the type of the parsed settlement data is a mutual redemption.
export const isParsedMutualRedemptionData = function (data) {
    return data.settlement.settlementType === SettlementType.MUTUAL;
};
// Determine if the type of the parsed settlement data is a payout.
export const isParsedPayoutData = function (data) {
    return data.settlement.settlementType === SettlementType.MATURATION || data.settlement.settlementType === SettlementType.LIQUIDATION;
};
//# sourceMappingURL=parsed-transactions.js.map