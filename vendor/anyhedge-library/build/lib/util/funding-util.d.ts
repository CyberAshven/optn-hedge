import type { Input, Output, Transaction } from '@bitauth/libauth';
import type { Utxo } from 'cashscript';
import type { ContractData, ContractSide, SignedFundingProposal, UnsignedFundingProposal } from '../interfaces/index.js';
interface InputWithValue extends Input {
    satoshis: bigint;
}
interface TransactionWithInputValue extends Transaction {
    inputs: InputWithValue[];
}
interface DecodedUnlockingBytecodeP2PKH {
    publicKey: string;
    signature: string;
}
/**
 * Encode a public key and signature into unlocking bytecode for a P2PKH locking bytecode.
 *
 * @param publicKey   public key to use in the unlocking bytecode.
 * @param signature   signature to use in the unlocking bytecode.
 *
 * @returns unlocking bytecode for the provided parameters.
 */
export declare const encodeUnlockingBytecodeP2PKH: (publicKey: string, signature: string) => Uint8Array;
/**
 * Decode a P2PKH unlocking bytecode into the corresponding signature and public key.
 *
 * @param unlockingBytecode   unlocking bytecode for a P2PKH locking bytecode.
 *
 * @returns public key and signature for the provided unlocking bytecode.
 */
export declare const decodeUnlockingBytecodeP2PKH: (unlockingBytecode: Uint8Array) => DecodedUnlockingBytecodeP2PKH;
/**
 * Convert a "UTXO" object to a Libauth "Input" object (with value preserved).
 *
 * @param utxo         UTXO object to be converted.
 * @param [sequence]   sequence number for the input (default 0xffffffff to indicate absence of time locks).
 *
 * @returns Libauth Input object for the UTXO.
 */
export declare const createUnsignedInput: (utxo: Utxo, sequence?: number) => InputWithValue;
/**
 * Create a Libauth Output object from an address and amount.
 *
 * @param address    address to encode in the output.
 * @param satoshis   satoshi amount to encode in the output.
 *
 * @throws {Error} if address cannot be decoded.
 * @returns Libauth Output object for the address and amount.
 */
export declare const createOutput: (address: string, satoshis: bigint) => Output;
/**
 * Constructs the required outputs for a funding transaction, including fee output if fee information is provided.
 *
 * @param contractData   contract data for the contract.
 *
 * @returns {Output[]} list of Libauth-compatible Outputs for the funding transaction
 */
export declare const constructFundingOutputs: (contractData: ContractData) => Output[];
/**
 * Generate a signing serialization based on the provided transaction / input related parameters.
 *
 * @param transaction                transaction to generate the signing serialization for.
 * @param inputSatoshis              amount of satoshis of the spending input.
 * @param inputIndex                 index of the spending input.
 * @param inputLockingBytecode       locking bytecode of the spending input.
 * @param signingSerializationType   hash type used in generating the signing serialization.
 *
 * @returns double SHA256 hash of the signing serialization generated for the specified parameters.
 */
export declare const generateSigningSerializationHash: (transaction: Transaction, inputSatoshis: bigint, inputIndex: number, inputLockingBytecode: Uint8Array, signingSerializationType: Uint8Array) => Uint8Array;
/**
 * Sign an unsigned transaction using the provided private key WIF, skipping inputs that are already signed.
 *
 * @param privateKeyWIF         private key WIF to use for signing.
 * @param unsignedTransaction   transaction object to be signed.
 *
 * @returns signed transaction.
 */
export declare const signTransactionP2PKH: (privateKeyWIF: string, unsignedTransaction: TransactionWithInputValue) => Promise<Transaction>;
/**
 * Deterministically generate a partial transaction from a funding proposal.
 *
 * @param fundingProposal   signed or unsigned funding proposal to generate a transaction for.
 *
 * @returns partial (signed or unsigned) transaction for funding proposal.
 */
export declare const generateTransactionFromFundingProposal: (fundingProposal: UnsignedFundingProposal | SignedFundingProposal) => TransactionWithInputValue;
/**
 * Merge the inputs of transaction 2 into transaction 1.
 *
 * @param transaction1   first partial transaction.
 * @param transaction2   second partial transaction.
 *
 * @returns complete transaction.
 */
export declare const mergeTransactionInputs: (transaction1: Transaction, transaction2: Transaction) => Transaction;
/**
 * Calculate the size of the passed transaction in bytes
 *
 * @param transaction   transaction to calculate the size of
 *
 * @returns size of the passed transaction in bytes
 */
export declare const calculateTransactionSize: (transaction: Transaction) => bigint;
/**
 * Estimate the transaction size of a dummy transaction in bytes, disregarding inputs
 *
 * @param outputs   outputs of the transaction to estimate
 *
 * @returns estimation of the transaction size in bytes, disregarding inputs
 */
export declare const estimateTransactionSizeWithoutInputs: (outputs: Output[]) => bigint;
/**
 * Estimates the bytes required for an input with the provided unlocking bytecode.
 *
 * @note for further details, read up on https://documentation.cash/protocol/blockchain/transaction.html
 *
 * @param unlockingBytecode   the unlocking bytecode that makes the input spendable.
 *
 * @returns estimated input size for inputs using the provided unlocking bytecode.
 */
export declare const estimateInputSize: (unlockingBytecode: string) => bigint;
/**
 * Estimates the bytes required for an P2PKH input with the provided signature and public key.
 * NOTE: This works with all signature sizes: ECDSA (70, 71, 72) and SCHNORR (65).
 *
 * @param signature   the signature that makes the input spendable.
 * @param publicKey   the public key required to verify the signature.
 *
 * @returns estimated input size for inputs using the provided signature and public key.
 */
export declare const estimateInputSizeP2PKH: (signature: string, publicKey: string) => bigint;
/**
 * Calculate the total required satoshis to pay for a contract funding, including
 * potential settlement service fees and miner fees. For miner fee calculation
 * it is assumed that the transaction contains 2 P2PKH inputs.
 *
 * @param contractData   contract data to calculate funding satoshis for.
 *
 * @returns the total satoshis required as input to a funding transaction.
 */
export declare const calculateRequiredFundingSatoshis: (contractData: ContractData, takerUnlockingScript?: string, makerUnlockingScript?: string) => bigint;
/**
 * Calculate the final funding satoshis required by a taker in a maker-taker scenario where
 * taker is assumed to be paying all contract related fees.
 *
 * @param contractData   contract data to calculate funding satoshis for.
 * @param takerSide      contract side matching the taker positions, either 'short' or 'long'.
 *
 * @returns the total satoshis the taker should provide as input into the funding transaction.
 */
export declare const calculateTakerFundingSatoshis: (contractData: ContractData, takerSide: ContractSide) => bigint;
export {};
//# sourceMappingURL=funding-util.d.ts.map