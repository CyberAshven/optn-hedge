import type { CompilationData, Output, Transaction, TransactionGenerationAttempt, TransactionGenerationError } from '@bitauth/libauth';
import type { Utxo } from 'cashscript';
import type { ContractParameters, RedemptionDataHex, SignedTransactionProposal, UnsignedTransactionProposal } from '../interfaces/index.js';
/**
 * Generate unlocking data from a private key WIF.
 *
 * @param privateKeyWIF        private key WIF of the current signing party
 * @param contractParameters   contract parameters of the relevant contract
 *
 * @throws {Error} if the private key WIF string is not valid.
 * @throws {Error} if the private key WIF does not belong to either party of the contract.
 * @returns An unlocking data object for the provided WIF
 * @private
 */
export declare const unlockingDataFromWIF: (privateKeyWIF: string, contractParameters: ContractParameters) => Promise<CompilationData<never>>;
/**
 * Generate libauth unlocking data from redemption data.
 *
 * @param redemptionData redemption data to convert to unlocking data.
 *
 * @returns unlocking data corresponding to the passed redemption data.
 * @private
 */
export declare const unlockingDataFromRedemptionData: (redemptionData: RedemptionDataHex) => CompilationData<never>;
/**
 * Convert a transaction proposal into a libauth transaction details object.
 *
 * @param transactionProposal   transaction proposal to be converted.
 *
 * @returns a corresponding transaction details object.
 * @private
 */
export declare const proposalToTransactionDetails: (transactionProposal: UnsignedTransactionProposal) => Transaction<Utxo, Output>;
/**
 * Extract redemption data list from a TransactionGenerationError object.
 *
 * Note: this function was implemented by Jason Dreyzehner (author of Libauth),
 * and changed to fit our linting rules by me. This will likely be integrated into
 * the libauth library in some different form, after which we can remove it from here.
 *
 * @param transactionGenerationError   failed transaction generation attempt.
 *
 * @returns a structured object that contains *all* resolved variables in the failed transaction generation attempt.
 * @private
 */
export declare const extractRedemptionDataList: (transactionGenerationError: TransactionGenerationError) => RedemptionDataHex[];
/**
 * Attempt to generate a transaction using a transaction proposal and relevant parameters.
 *
 * @param transactionProposal     transaction proposal to attempt generation with.
 * @param redeemScriptHex         redeem script hex string of the relevant contract.
 * @param unlockingDataPerInput   unlocking data for each of the transaction proposal's inputs.
 *
 * @returns a successful or failed transaction generation attempt.
 * @private
 */
export declare const attemptTransactionGeneration: (transactionProposal: UnsignedTransactionProposal, redeemScriptHex: string, unlockingDataPerInput: CompilationData<never>[]) => Promise<TransactionGenerationAttempt>;
/**
 * Merge the redemption data of two separate transaction proposals.
 *
 * @param signedProposal1   first signed transaction proposal.
 * @param signedProposal2   second signed transaction proposal.
 *
 * @throws {Error} if the transaction details of the proposals don't match.
 * @throws {Error} if the redemption data lists of the proposals have different lengths.
 * @returns a new signed proposal with merged redemption data.
 * @private
 */
export declare const mergeSignedProposals: (signedProposal1: SignedTransactionProposal, signedProposal2: SignedTransactionProposal) => SignedTransactionProposal;
//# sourceMappingURL=mutual-redemption-util.d.ts.map