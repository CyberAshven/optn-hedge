import type { Utxo } from 'cashscript';
import type { ContractData } from './contract-data.js';
export interface UnsignedFundingProposal {
    contractData: ContractData;
    utxo: Utxo;
}
export interface SignedFundingProposalP2PKH extends UnsignedFundingProposal {
    publicKey: string;
    signature: string;
}
/** A funding proposal that provides the raw unlocking bytecode. */
export interface SignedFundingProposalRaw extends UnsignedFundingProposal {
    /** The unlocking script (as hexidecimal) */
    unlockingScript: string;
}
export type SignedFundingProposal = SignedFundingProposalP2PKH | SignedFundingProposalRaw;
//# sourceMappingURL=collaborative-funding.d.ts.map