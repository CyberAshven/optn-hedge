import { addressContentsToLockingBytecode, LockingBytecodeType, binToHex, cashAddressToLockingBytecode, encodeTransaction, encodeDataPush, generateSigningSerializationBCH, hexToBin, secp256k1, SigningSerializationFlag, bigIntToCompactSize, hash160, sha256 } from '@bitauth/libauth';
import { utils as cashscriptUtils } from 'cashscript';
import { DUST_LIMIT, P2PKH_INPUT_SIZE } from '../constants.js';
import { calculateTotalSats } from './anyhedge-util.js';
import { decodeWIF, derivePublicKey } from './bitcoincash-util.js';
import { debug } from './javascript-util.js';
/**
 * Encode a public key and signature into unlocking bytecode for a P2PKH locking bytecode.
 *
 * @param publicKey   public key to use in the unlocking bytecode.
 * @param signature   signature to use in the unlocking bytecode.
 *
 * @returns unlocking bytecode for the provided parameters.
 */
export const encodeUnlockingBytecodeP2PKH = function (publicKey, signature) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['encodeUnlockingBytecodeP2PKH() <=', arguments]);
    // Encode the signature and public key into unlocking bytecode.
    const unlockingBytecode = cashscriptUtils.scriptToBytecode([hexToBin(signature), hexToBin(publicKey)]);
    // Output function result for easier collection of test data.
    debug.result(['encodeUnlockingBytecodeP2PKH() =>', unlockingBytecode]);
    return unlockingBytecode;
};
/**
 * Decode a P2PKH unlocking bytecode into the corresponding signature and public key.
 *
 * @param unlockingBytecode   unlocking bytecode for a P2PKH locking bytecode.
 *
 * @returns public key and signature for the provided unlocking bytecode.
 */
export const decodeUnlockingBytecodeP2PKH = function (unlockingBytecode) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['decodeUnlockingBytecodeP2PKH() <=', arguments]);
    // Extract the signature and public key from the unlocking bytecode
    const [signatureBin, publicKeyBin] = cashscriptUtils.bytecodeToScript(unlockingBytecode);
    // Convert the signature and public key to hex and put them in an object
    const decodedUnlockingBytecode = {
        publicKey: binToHex(publicKeyBin),
        signature: binToHex(signatureBin),
    };
    // Output function result for easier collection of test data.
    debug.result(['decodeUnlockingBytecodeP2PKH() =>', decodedUnlockingBytecode]);
    return decodedUnlockingBytecode;
};
/**
 * Convert a "UTXO" object to a Libauth "Input" object (with value preserved).
 *
 * @param utxo         UTXO object to be converted.
 * @param [sequence]   sequence number for the input (default 0xffffffff to indicate absence of time locks).
 *
 * @returns Libauth Input object for the UTXO.
 */
export const createUnsignedInput = function (utxo, sequence = 0xffffffff) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['createUnsignedInput() <=', arguments]);
    // Construct an unsigned input from the UTXO (including the value in satoshis)
    const unsignedInput = {
        outpointTransactionHash: hexToBin(utxo.txid),
        outpointIndex: utxo.vout,
        sequenceNumber: sequence,
        unlockingBytecode: new Uint8Array(),
        satoshis: utxo.satoshis,
    };
    // Output function result for easier collection of test data.
    debug.result(['createUnsignedInput() =>', unsignedInput]);
    return unsignedInput;
};
/**
 * Create a Libauth Output object from an address and amount.
 *
 * @param address    address to encode in the output.
 * @param satoshis   satoshi amount to encode in the output.
 *
 * @throws {Error} if address cannot be decoded.
 * @returns Libauth Output object for the address and amount.
 */
export const createOutput = function (address, satoshis) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['createOutput() <=', arguments]);
    // Throw an error if the output requested is smaller than the dust limit.
    if (satoshis < DUST_LIMIT) {
        throw (new Error(`Cannot add an output to ${address} of ${satoshis} satoshis, as it is below the dust limit (${DUST_LIMIT}).`));
    }
    // Generate the locking script for the passed address.
    const lockScriptResult = cashAddressToLockingBytecode(address);
    // If lockScriptResult is a string, it represents an error, so we throw it.
    if (typeof lockScriptResult === 'string')
        throw (new Error(lockScriptResult));
    // Extract the bytecode (locking script) from the lockScriptResult.
    const lockingBytecode = lockScriptResult.bytecode;
    // Assemble the output.
    const output = { lockingBytecode, valueSatoshis: satoshis };
    // Output function result for easier collection of test data.
    debug.result(['createOutput() =>', output]);
    return output;
};
/**
 * Constructs the required outputs for a funding transaction, including fee output if fee information is provided.
 *
 * @param contractData   contract data for the contract.
 *
 * @returns {Output[]} list of Libauth-compatible Outputs for the funding transaction
 */
export const constructFundingOutputs = function (contractData) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['constructFundingOutputs() <=', arguments]);
    // Create an output to the contract address for the required total contract satoshis
    const outputs = [createOutput(contractData.address, calculateTotalSats(contractData.metadata))];
    // Add a fee output for the required amount if fee information is present
    for (const { address, satoshis } of contractData.fees) {
        outputs.push(createOutput(address, satoshis));
    }
    // Output function result for easier collection of test data.
    debug.result(['constructFundingOutputs() =>', outputs]);
    return outputs;
};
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
export const generateSigningSerializationHash = function (transaction, inputSatoshis, inputIndex, inputLockingBytecode, signingSerializationType) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['generateSigningSerializationHash() <=', arguments]);
    // Include the source output for the input being compiled
    const sourceOutputs = [];
    // For this use, only the source output at `inputIndex` needs to be defined, any others would be ignored
    sourceOutputs[inputIndex] = {
        // For this use, `lockingBytecode` is not read, so it can be an empty Uint8Array
        lockingBytecode: Uint8Array.of(),
        // the value in satoshis of the UTXO spent by this signature
        valueSatoshis: inputSatoshis,
    };
    // Generate the signing serialization from this transaction context and additional data.
    const signingSerialization = generateSigningSerializationBCH(
    // Provide the Libauth CompilationContextBCH
    { transaction, inputIndex, sourceOutputs }, {
        // The covered bytecode is the full locking bytecode for the provided input
        coveredBytecode: inputLockingBytecode,
        // The signing serialization type is provided in this function's parameters
        signingSerializationType,
    });
    // Take the double SHA256 of the signing serialization to sign.
    const messageHash = sha256.hash(sha256.hash(signingSerialization));
    // Output function result for easier collection of test data.
    debug.result(['generateSigningSerializationHash() =>', messageHash]);
    return messageHash;
};
/**
 * Sign an unsigned transaction using the provided private key WIF, skipping inputs that are already signed.
 *
 * @param privateKeyWIF         private key WIF to use for signing.
 * @param unsignedTransaction   transaction object to be signed.
 *
 * @returns signed transaction.
 */
export const signTransactionP2PKH = async function (privateKeyWIF, unsignedTransaction) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['signTransactionP2PKH() <=', arguments]);
    // Decode WIF into a private key.
    const privateKeyHex = decodeWIF(privateKeyWIF);
    // Derive public key from the private key.
    const publicKeyHex = derivePublicKey(privateKeyWIF);
    // Hash the public key.
    const publicKeyHashBin = hash160(hexToBin(publicKeyHex));
    // Generate the inputs' locking bytecode based on the provided public key.
    const addressContents = { payload: publicKeyHashBin, type: LockingBytecodeType.p2pkh };
    const previousLockingBytecode = addressContentsToLockingBytecode(addressContents);
    // Use the SIGHASH_ALL | SIGHASH_ANYONE_CAN_PAY flags so that extra inputs may be added by other participants.
    // Also include the SIGHASH_FORK_ID flag, which is required for all transactions on BCH.
    const hashType = Uint8Array.of(SigningSerializationFlag.allOutputs | SigningSerializationFlag.singleInput | SigningSerializationFlag.forkId);
    // Sign all inputs.
    const signedInputs = unsignedTransaction.inputs.map((input, inputIndex) => {
        // Skip inputs that are already signed.
        if (binToHex(input.unlockingBytecode) !== '') {
            return input;
        }
        // Generate a signing serialization hash to be signed.
        const signingSerializationHash = generateSigningSerializationHash(unsignedTransaction, input.satoshis, inputIndex, previousLockingBytecode, hashType);
        // Schnorr sign the message hash using the provided private key.
        const signature = secp256k1.signMessageHashSchnorr(hexToBin(privateKeyHex), signingSerializationHash);
        if (typeof signature === 'string') {
            throw new Error(signature);
        }
        // Append the hashtype to the signature.
        const transactionSignature = new Uint8Array([...signature, ...hashType]);
        // Encode the public key and transaction signature into unlocking bytecode.
        const unlockingBytecode = encodeUnlockingBytecodeP2PKH(publicKeyHex, binToHex(transactionSignature));
        // Add the unlocking bytecode to the input.
        const signedInput = {
            outpointIndex: input.outpointIndex,
            outpointTransactionHash: input.outpointTransactionHash,
            sequenceNumber: input.sequenceNumber,
            unlockingBytecode: unlockingBytecode,
        };
        return signedInput;
    });
    // Add the signed inputs to the transaction.
    const signedTransaction = {
        inputs: signedInputs,
        outputs: unsignedTransaction.outputs,
        locktime: unsignedTransaction.locktime,
        version: unsignedTransaction.version,
    };
    // Output function result for easier collection of test data.
    debug.result(['signTransactionP2PKH() =>', signedTransaction]);
    return signedTransaction;
};
/**
 * Deterministically generate a partial transaction from a funding proposal.
 *
 * @param fundingProposal   signed or unsigned funding proposal to generate a transaction for.
 *
 * @returns partial (signed or unsigned) transaction for funding proposal.
 */
export const generateTransactionFromFundingProposal = function (fundingProposal) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['generateTransactionFromFundingProposal() <=', arguments]);
    // Determine outputs required for the funding transaction.
    const fundingOutputs = constructFundingOutputs(fundingProposal.contractData);
    // Transform the proposal's UTXO to an unsigned "Input" object.
    const input = createUnsignedInput(fundingProposal.utxo);
    // If a raw unlocking script has been provided (e.g. for P2SH inputs), add the unlocking script to our input.
    if ('unlockingScript' in fundingProposal) {
        input.unlockingBytecode = hexToBin(fundingProposal.unlockingScript);
    }
    // If the proposal contains P2PKH signing data, we add the encoded unlocking bytecode to the input.
    else if ('signature' in fundingProposal && 'publicKey' in fundingProposal) {
        input.unlockingBytecode = encodeUnlockingBytecodeP2PKH(fundingProposal.publicKey, fundingProposal.signature);
    }
    // If only part of the data needed to unlock P2PKH is present in the proposal, we throw an error.
    else if ('signature' in fundingProposal || 'publicKey' in fundingProposal) {
        throw (new Error('Incomplete unlocking data provided in funding proposal'));
    }
    // Construct a partial unsigned or signed transaction.
    // Note that we set locktime to zero to disable time locks.
    const transaction = {
        version: 2,
        inputs: [input],
        outputs: fundingOutputs,
        locktime: 0,
    };
    // Output function result for easier collection of test data.
    debug.result(['generateTransactionFromFundingProposal() =>', transaction]);
    return transaction;
};
/**
 * Merge the inputs of transaction 2 into transaction 1.
 *
 * @param transaction1   first partial transaction.
 * @param transaction2   second partial transaction.
 *
 * @returns complete transaction.
 */
export const mergeTransactionInputs = function (transaction1, transaction2) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['mergeTransactionInputs() <=', arguments]);
    // Merge inputs for both transactions.
    const mergedInputs = [...transaction1.inputs, ...transaction2.inputs];
    // Add the merged inputs to transaction 1.
    const mergedTransaction = { ...transaction1, inputs: mergedInputs };
    // Output function result for easier collection of test data.
    debug.result(['mergeTransactionInputs() =>', mergedTransaction]);
    return mergedTransaction;
};
/**
 * Calculate the size of the passed transaction in bytes
 *
 * @param transaction   transaction to calculate the size of
 *
 * @returns size of the passed transaction in bytes
 */
export const calculateTransactionSize = function (transaction) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['calculateTransactionSize() <=', arguments]);
    // Calculate the byte length of the encoded transaction
    const transactionSize = BigInt(encodeTransaction(transaction).byteLength);
    // Output function result for easier collection of test data.
    debug.result(['calculateTransactionSize() =>', transactionSize]);
    return transactionSize;
};
/**
 * Estimate the transaction size of a dummy transaction in bytes, disregarding inputs
 *
 * @param outputs   outputs of the transaction to estimate
 *
 * @returns estimation of the transaction size in bytes, disregarding inputs
 */
export const estimateTransactionSizeWithoutInputs = function (outputs) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['estimateTransactionSizeWithoutInputs() <=', arguments]);
    // Create an estimation transaction without inputs and dummy data for locktime and version
    const estimationTransaction = { inputs: [], outputs, locktime: 0, version: 0 };
    // Estimate the size of that transaction
    const estimatedTransactionSize = calculateTransactionSize(estimationTransaction);
    // Output function result for easier collection of test data.
    debug.result(['estimateTransactionSizeWithoutInputs() =>', estimatedTransactionSize]);
    return estimatedTransactionSize;
};
/**
 * Estimates the bytes required for an input with the provided unlocking bytecode.
 *
 * @note for further details, read up on https://documentation.cash/protocol/blockchain/transaction.html
 *
 * @param unlockingBytecode   the unlocking bytecode that makes the input spendable.
 *
 * @returns estimated input size for inputs using the provided unlocking bytecode.
 */
export const estimateInputSize = function (unlockingBytecode) {
    // Define the fixed size components.
    const previousOutputTransactionHashSize = 32n;
    const previousOutputTransactionIndex = 4n;
    const sequenceNumber = 4n;
    // Sum up the fixed size components.
    const fixedInputLength = previousOutputTransactionHashSize + previousOutputTransactionIndex + sequenceNumber;
    // Determine the dynamic sizes.
    // NOTE: Naming is kinda hard here, but the "length" is the variable integer part of the input,
    //       and the content is the length of the unlocking script itself.
    const inputUnlockingBytecodeContent = BigInt(hexToBin(unlockingBytecode).byteLength);
    const inputUnlockingBytecodeLength = BigInt(bigIntToCompactSize(inputUnlockingBytecodeContent).byteLength);
    return fixedInputLength + inputUnlockingBytecodeLength + inputUnlockingBytecodeContent;
};
/**
 * Estimates the bytes required for an P2PKH input with the provided signature and public key.
 * NOTE: This works with all signature sizes: ECDSA (70, 71, 72) and SCHNORR (65).
 *
 * @param signature   the signature that makes the input spendable.
 * @param publicKey   the public key required to verify the signature.
 *
 * @returns estimated input size for inputs using the provided signature and public key.
 */
export const estimateInputSizeP2PKH = function (signature, publicKey) {
    // Arrange into unlocking push operations.
    const unlockingPushOperations = [
        ...encodeDataPush(hexToBin(signature)),
        ...encodeDataPush(hexToBin(publicKey)),
    ];
    // Merge to an unlocking bytecode.
    const unlockingBytecode = binToHex(new Uint8Array(unlockingPushOperations));
    // Return the input size.
    return estimateInputSize(unlockingBytecode);
};
/**
 * Calculate the total required satoshis to pay for a contract funding, including
 * potential settlement service fees and miner fees. For miner fee calculation
 * it is assumed that the transaction contains 2 P2PKH inputs.
 *
 * @param contractData   contract data to calculate funding satoshis for.
 *
 * @returns the total satoshis required as input to a funding transaction.
 */
export const calculateRequiredFundingSatoshis = function (contractData, takerUnlockingScript, makerUnlockingScript) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['calculateRequiredFundingSatoshis() <=', arguments]);
    // Construct the funding outputs required (including potential fee output)
    const fundingOutputs = constructFundingOutputs(contractData);
    // Calculate the sum of the satoshis of all outputs
    const fundingSatoshis = fundingOutputs
        .reduce((totalSatoshis, { valueSatoshis }) => totalSatoshis + valueSatoshis, BigInt('0'));
    // Estimate the input sizes used for maker and taker, assuming both maker and taker are using P2PKH.
    let makerInputSize = P2PKH_INPUT_SIZE;
    let takerInputSize = P2PKH_INPUT_SIZE;
    // Update to a more accurate maker input size if the makers unlocking script was provided.
    // NOTE: We still cap to at least P2PKH_INPUT_SIZE to remain backwards compatible in case of small signatures.
    if (typeof makerUnlockingScript === 'string') {
        const makerEstimatedInputSize = estimateInputSize(makerUnlockingScript);
        makerInputSize = (makerEstimatedInputSize < P2PKH_INPUT_SIZE ? P2PKH_INPUT_SIZE : makerEstimatedInputSize);
    }
    // Update to a more accurate taker input size if the takers unlocking script was provided.
    // NOTE: We still cap to at least P2PKH_INPUT_SIZE to remain backwards compatible in case of small signatures.
    if (typeof takerUnlockingScript === 'string') {
        const takerEstimatedInputSize = estimateInputSize(takerUnlockingScript);
        takerInputSize = (takerEstimatedInputSize < P2PKH_INPUT_SIZE ? P2PKH_INPUT_SIZE : takerEstimatedInputSize);
    }
    // Estimate the expected transaction fees (based on the assumption of 2 P2PKH inputs)
    // Note: funding sats miner fee is to cover the settlement transaction. This miner fee is to cover the funding transaction.
    const minerFeeSatoshis = estimateTransactionSizeWithoutInputs(fundingOutputs) + makerInputSize + takerInputSize;
    // Add the funding satoshis and miner fee satoshis to get the total required satoshis
    const totalRequiredSatoshis = fundingSatoshis + minerFeeSatoshis;
    // Output function result for easier collection of test data.
    debug.result(['calculateRequiredFundingSatoshis() =>', totalRequiredSatoshis]);
    return totalRequiredSatoshis;
};
/**
 * Calculate the final funding satoshis required by a taker in a maker-taker scenario where
 * taker is assumed to be paying all contract related fees.
 *
 * @param contractData   contract data to calculate funding satoshis for.
 * @param takerSide      contract side matching the taker positions, either 'short' or 'long'.
 *
 * @returns the total satoshis the taker should provide as input into the funding transaction.
 */
export const calculateTakerFundingSatoshis = function (contractData, takerSide) {
    // Output function call arguments for easier collection of test data.
    // eslint-disable-next-line prefer-rest-params
    debug.params(['calculateTakerFundingSatoshis() <=', arguments]);
    // Extract the fee and input satoshis.
    const { metadata, fees } = contractData;
    const { shortPayoutAddress, shortInputInSatoshis, longPayoutAddress, longInputInSatoshis } = metadata;
    // Determine the takerInputSatoshis and address.
    const takerInputSatoshis = (takerSide === 'short' ? shortInputInSatoshis : longInputInSatoshis);
    const takerPayoutAddress = (takerSide === 'short' ? shortPayoutAddress : longPayoutAddress);
    // Start with no fees.
    let totalTakerFeesInSatoshis = BigInt('0');
    // Add up all the fees that are not being paid to the taker.
    for (const { address, satoshis } of fees) {
        // TODO: use lockscript or payload to compare. We don't care about prefix, intent, etc. only address as identity.
        if (address !== takerPayoutAddress) {
            totalTakerFeesInSatoshis += satoshis;
        }
    }
    // Add the sum of all fees to the takerInputSatoshis
    const takerFundingSatoshis = takerInputSatoshis + totalTakerFeesInSatoshis;
    // Output function result for easier collection of test data.
    debug.result(['calculateTakerFundingSatoshis() =>', takerFundingSatoshis]);
    return takerFundingSatoshis;
};
//# sourceMappingURL=funding-util.js.map