import type { ContractFunding, ContractMetadata, ContractParameters, ParsedFunding, ParsedSettlementData } from '../interfaces/index.js';
import type { Output, AuthenticationInstruction, AuthenticationInstructionMaybeMalformed } from '@bitauth/libauth';
import type { Contract, Transaction, Utxo } from 'cashscript';
/**
* Helper function to calculate the total sats for a contract (inputs, miner fees, dust cost)
*
* @param contractMetadata   a ContractMetadata object including the sats information for a contract.
*
* @returns the number of total sats that are contained in the contract.
* @private
*/
export declare const calculateTotalSats: (contractMetadata: ContractMetadata) => bigint;
/**
 * Generates a private key hex string used in the redemption of an AnyHedge contract
 * with the provided address
 *
 * @param address   the contract's address
 *
 * @returns the private key used to redeem the AnyHedge contract
 * @private
 */
export declare const deriveRedemptionKeyFromAddress: (address: string) => string;
/**
 * Convert a CashScript UTXO to a ContractFunding interface.
 *
 * @param coin   CashScript UTXO to be converted.
 *
 * @returns ContractFunding interface.
 * @private
 */
export declare const contractCoinToFunding: (coin: Utxo) => ContractFunding;
/**
 * Convert a ContractFunding interface to a CashScript UTXO.
 *
 * @param funding   contract funding interface.
 *
 * @returns CashScript UTXO.
 * @private
 */
export declare const contractFundingToCoin: (funding: ContractFunding) => Utxo;
/**
 * @param funding   contract funding.
 *
 * @returns contract funding UTXO's outpoint as a hex string.
 * @private
 */
export declare const contractFundingToOutpoint: (funding: ContractFunding) => string;
/**
 * Build a CashScript Transaction instance for a payout transaction.
 *
 * @param contract              CashScript contract to use for building the transaction.
 * @param contractParameters    contract parameters to use in the payout transaction.
 * @param contractFunding       contract funding to spend from in the payout transaction.
 * @param settlementMessage     oracle price message used in the payout transaction.
 * @param settlementSignature   signature over the oracle message.
 * @param previousMessage       oracle price message used in the payout transaction.
 * @param previousSignature     signature over the oracle message.
 * @param shortPayoutSats       amount to be paid out to the short.
 * @param longPayoutSats        amount to be paid out to the long.
 * @param minerFeeSats          amount to be used for miner fee.
 *
 * @returns a CashScript Transaction for a payout transaction with the correct details.
 * @private
 */
export declare const buildPayoutTransaction: ({ contract, contractFunding, contractParameters, shortPayoutSats, longPayoutSats, previousMessage, previousSignature, settlementMessage, settlementSignature, minerFeeSats, }: {
    contract: Contract;
    contractParameters: ContractParameters;
    contractFunding: ContractFunding;
    settlementMessage: string;
    settlementSignature: string;
    previousMessage: string;
    previousSignature: string;
    shortPayoutSats: bigint;
    longPayoutSats: bigint;
    minerFeeSats: bigint;
}) => Promise<Transaction>;
/**
 * Estimate the required miner fee to execute a redemption transaction for a contract.
 *
 * @param contract             CashScript contract instance to use in the estimation.
 * @param contractParameters   contract parameters to use in the estimation.
 * @param feeRate              amount of satoshis to pay per byte of transaction data.
 *
 * @returns an estimate of the payout transaction size for this contract.
 * @private
 */
export declare const estimatePayoutTransactionFee: (contract: Contract, contractParameters: ContractParameters, feeRate?: number) => Promise<bigint>;
/**
 * Decodes a script parameter as an integer, whether it is an OP_X or OP_PUSHDATA.
 *
 * @param {AuthenticationInstruction} parameter
 *
 * @returns {bigint}
 * @private
 */
export declare const decodeParameterAsInteger: (parameter: AuthenticationInstruction) => bigint;
/**
 * Decodes a script parameter as the pushed bytes of OP_PUSHDATA.
 *
 * @param {AuthenticationInstruction} parameter
 *
 * @returns {string}
 * @private
 */
export declare const decodeParameterAsData: (parameter: AuthenticationInstruction) => string;
/**
 * Confirm that the parameters are not malformed and return the cleanly typed result.
 *
 * @param {AuthenticationInstructionMaybeMalformed[]} parametersMaybeMalformed
 *
 * @returns {AuthenticationInstruction[]}
 * @private
 */
export declare const confirmParametersNotMalformed: (parametersMaybeMalformed: AuthenticationInstructionMaybeMalformed[]) => AuthenticationInstruction[];
/**
 * Extract the constructor parameters from a redeem script.
 *
 * @param redeemScript   redeem script extracted from a settlement transaction.
 *
 * @throws {Error} if the redeem script does not match expectations for an AnyHedge contract.
 * @returns ContractParameters object.
 * @private
 */
export declare const extractConstructorParameters: (redeemScript: Uint8Array) => ContractParameters;
/**
 * Checks whether a passed redeem script hex string belongs to an AnyHedge contract.
 *
 * @param redeemScriptHex   redeem script extracted from a settlement transaction.
 *
 * @returns true if it matches AnyHedge bytecode, false if not.
 * @private
 */
export declare const isAnyHedgeRedeemScript: (redeemScriptHex: string) => boolean;
/**
 * Given a list of transaction outputs, and a short and long input script, return
 * the payout satoshis for the short and long parties.
 *
 * @param outputs              list of transaction outputs to parse
 * @param shortLockScriptHex   short lock script
 * @param longLockScriptHex    long lock script
 *
 * @returns object containing short and long satoshis if they could be parsed from the outputs.
 * @throws if the outputs argument does not contain exactly 1 output match for each of short and long
 * @private
 */
export declare const parseTransactionOutputs: (outputs: Output[], shortLockScriptHex: string, longLockScriptHex: string) => {
    shortPayoutInSatoshis: bigint;
    longPayoutInSatoshis: bigint;
};
/**
 * Extract the input parameters for a mutual redemption transaction and build
 * ContractParameters and ContractSettlement objects.
 *
 * @param inputParameters      list of input parameters as PUSH operations.
 * @param transactionHashHex   transaction hash hex string for the settlement transaction.
 * @param outputs              list of transaction outputs.
 * @param funding              contract funding that was already parsed.
 *
 * @throws {SettlementParseError} if the redeem script does not match expectations for an AnyHedge contract.
 * @returns ContractParameters and ContractSettlement objects.
 * @private
 */
export declare const parseMutualRedemptionTransaction: (transactionHashHex: string, inputParameters: AuthenticationInstruction[], outputs: Output[], funding: ParsedFunding) => Promise<ParsedSettlementData>;
/**
 * Extract the input parameters for a payout transaction and build
 * ContractParameters and ContractSettlement objects.
 *
 * @param transactionHashHex   transaction hash hex string for the settlement transaction.
 * @param inputParameters      list of input parameters as PUSH operations.
 * @param outputs              list of transaction outputs.
 * @param funding              contract funding that was already parsed.
 *
 * @throws {SettlementParseError} if the redeem script does not match expectations for an AnyHedge contract.
 * @returns ContractParameters and ContractSettlement objects.
 * @private
 */
export declare const parsePayoutTransaction: (transactionHashHex: string, inputParameters: AuthenticationInstruction[], outputs: Output[], funding: ParsedFunding) => Promise<ParsedSettlementData>;
/**
 * Parse a settlement transaction to extract as much data as possible, ending up with
 * ContractParameters, ContractSettlement and ContractFunding objects, depending on what data
 * could be retrieved.
 *
 * @param settlementTransactionHex   hex string for the settlement transaction
 *
 * @throws {Error} when the passed transaction hex cannot be parsed by Libauth.
 * @throws {SettlementParseError} if the transaction does not have exactly one input.
 * @throws {SettlementParseError} if the transaction does not have exactly two outputs.
 * @throws {SettlementParseError} if the unlocking script does not include exactly 6 or 10 input parameters.
 * @throws {SettlementParseError} if the redeem script does not match expectations for an AnyHedge contract.
 * @returns ContractParameters, ContractSettlement, and ContractFunding objects.
 * @private
 */
export declare const parseSettlementTransaction: (settlementTransactionHex: string) => Promise<ParsedSettlementData>;
//# sourceMappingURL=anyhedge-util.d.ts.map