import type { ContractParameters, ContractSettlement, ContractFunding } from './contract-data.js';
export type ParsedFunding = Omit<ContractFunding, 'fundingSatoshis'>;
export type ParsedSettlement = Pick<ContractSettlement, 'settlementTransactionHash' | 'settlementType'> & Partial<ContractSettlement>;
export interface ParsedSettlementData {
    address: string;
    funding: ParsedFunding;
    settlement: ParsedSettlement;
    parameters: ContractParameters;
}
export declare const isParsedMutualRedemptionData: (data: ParsedSettlementData) => boolean;
export declare const isParsedPayoutData: (data: ParsedSettlementData) => boolean;
//# sourceMappingURL=parsed-transactions.d.ts.map