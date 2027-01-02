import type { ContractDataV1, ContractDataV2 } from '../interfaces/index.js';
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
export declare const castContractDataV1toContractDataV2: (contractDataV1: ContractDataV1) => ContractDataV2;
//# sourceMappingURL=compatibility-util.d.ts.map