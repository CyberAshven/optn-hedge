'use strict';

Object.defineProperty(exports, '__esModule', { value: true });

var libauth = require('@bitauth/libauth');
var debugLog = require('debug');

function _interopDefaultLegacy (e) { return e && typeof e === 'object' && 'default' in e ? e : { 'default': e }; }

var debugLog__default = /*#__PURE__*/_interopDefaultLegacy(debugLog);

/**
 * Encode an integer as a 1-byte Int8LE and store it in a Uint8Array.
 *
 * This method will return an incorrect result for values outside of the range
 * `0x00` to `0xff`.
 *
 * @param {number} value - the number to encode
 */
/**
 * Returns a suitable push op_code to use to push data into an op_return.
 *
 * @param byteLength {number}   The length of the message to get a push code for.
 *
 * @returns {Uint8Array} the push code(s) to use.
 * @throws {Error} an error if length is longer than 256.
 */
const getPushDataOpcode = function (byteLength) {
    if (byteLength === 0)
        return Uint8Array.from([0x4c, 0x00]);
    if (byteLength < 76)
        return Uint8Array.from([byteLength]);
    if (byteLength < 256)
        return Uint8Array.from([0x4c, byteLength]);
    throw Error('byteLength is too large.');
};

// Import the logging library.
// Initialize support for debug message management.
const debug = {
    errors: debugLog__default["default"]('oracle:errors'),
    action: debugLog__default["default"]('oracle:action'),
    object: debugLog__default["default"]('oracle:object'),
    network: debugLog__default["default"]('oracle:network'),
    warning: debugLog__default["default"]('oracle:warning'),
};

// Import library for parsing hex strings.
/**
 * Oracle Protocol Constants
 * @namespace
 */
const OracleProtocol = {
    /** Oracle protocol identified to use in OP_RETURN outputs. */
    IDENTIFIER: libauth.hexToBin('71808079'),
    /** Network Port to use for requests. */
    PORT_REQUEST: 7083,
    /** Network Port to use for broadcasts. */
    PORT_BROADCAST: 7084,
    /** Network Port to use for relays. */
    PORT_RELAY: 7085,
    /** Network Host for all interfaces (*). */
    ADDRESS_ANY: '*',
    /** Network Host to use for local interface (127.0.0.1). */
    ADDRESS_LOCAL: '127.0.0.1',
    /** The minimum message length in bytes of an oracle message, assuming the content of the message is exactly 1 byte large. */
    MINIMUM_MESSAGE_LENGTH: 12,
    // the number of milliseconds to wait while sending a message using Request.send function
    // value of -1 results in waiting asynchronously until the message has been queued.
    // NOTE: This time is only dependent on local conditions, as it measures time to place message in a network queue.
    DEFAULT_SEND_TIMEOUT: 250,
    // the number of milliseconds to wait while receiving a message using Request.receive function
    // value of -1 results in waiting asynchronously until a message is available
    // NOTE: This time is mostly network dependent, as it measures the full round-trip time of the request.
    DEFAULT_RECEIVE_TIMEOUT: 4750,
    // Map of metadata name and types.
    // The types (or values in the below hash) correspond to the dataSequenceOrType attribute of the oracle message
    //  or metadataType attribute of a parsed metadata message
    METADATA_TYPES: {
        '-1': { name: 'OPERATOR_NAME', description: 'Human readable name of the operator of the oracle', format: 'string' },
        '-2': { name: 'OPERATOR_WEBSITE', description: 'Link to more information on the operator of the oracle', format: 'string' },
        '-3': { name: 'RELAY_SERVER', description: 'Link to relay server where this oracle\'s messages can be acquired', format: 'string' },
        '-4': { name: 'STARTING_TIMESTAMP', description: 'Unix timestamp at which users can expect the oracle to start reliably producing price messages', format: 'Number' },
        '-5': { name: 'ENDING_TIMESTAMP', description: 'Unix timestamp at which users can expect the oracle to stop reliably producing price messages', format: 'Number' },
        '-6': { name: 'ATTESTATION_SCALING', description: 'Scaling value that the source price was multiplied by in order to retain precision when stored as an integer in oracle messages', format: 'Number' },
        '-7': { name: 'ATTESTATION_PERIOD', description: 'How often the oracle creates a price message in milliseconds', format: 'Number' },
        '-8': { name: 'OPERATOR_HASH', description: 'Sha256 hash of the policy referenced by OPERATOR_WEBSITE', format: 'string' },
        '-51': { name: 'SOURCE_NAME', description: 'Human readable name of the data source the oracle observes', format: 'string' },
        '-52': { name: 'SOURCE_WEBSITE', description: 'Link to more information on the data source the oracle', format: 'string' },
        '-53': { name: 'SOURCE_NUMERATOR_UNIT_NAME', description: 'Human readable name of the original source data numerator', format: 'string' },
        '-54': { name: 'SOURCE_NUMERATOR_UNIT_CODE', description: 'Short code of the original source data numerator (Commonly ISO-4217 currency codes, but not required)', format: 'string' },
        '-55': { name: 'SOURCE_HASH', description: 'Sha256 hash of the policy referenced by SOURCE_WEBSITE', format: 'string' },
        '-56': { name: 'SOURCE_DENOMINATOR_UNIT_NAME', description: 'Human readable name of the original source data denominator', format: 'string' },
        '-57': { name: 'SOURCE_DENOMINATOR_UNIT_CODE', description: 'Short code of the original source data denominator (Commonly ISO-4217 currency codes, but not required)', format: 'string' },
    },
};

// Import library for managing bitcoin cash cryptography.
// Define re-usable OP_RETURN binary opcode.
// TODO: See if this exist in a convenient form in libauth.
const OP_RETURN = libauth.hexToBin('6A');
/**
 * Functions to manage oracle messages.
 */
class OracleData {
    /**
     * Validates that the provided value is an integer number that is safe to use in script.
     *
     * @param name            {string}    Name of the value to use in error messages.
     * @param value           {number}    Value to validate boundaries for.
     * @param byteLength      {number}    Number of bytes the number will use.
     * @param allowNegative   {boolean}   If false, throws an error if the value is negative.
     * @param allowPositive   {boolean}   If false, throws an error if the value is positive.
     * @param allowZero       {boolean}   If false, throws an error if the value is zero.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided value is something other than a valid, integer number in the acceptable range.
     */
    static async validateScriptIntegerBoundaries(name, value, byteLength, allowNegative = false, allowPositive = true, allowZero = false) {
        // Throw an error if the provided value is not a number.
        if (typeof value !== 'number') {
            throw (new Error(`Provided ${name} is not a number.`));
        }
        // Throw an error if the provided value is not an integer.
        if (value !== Math.floor(value)) {
            throw (new Error(`Provided ${name} (${value}) is not a valid integer.`));
        }
        // Calculate the largest possible script value given the byteLength.
        const availableBits = (byteLength * 8) - 1;
        const maxScriptValue = ((2 ** availableBits) - 1);
        // Throw an error if the provided value is outside of the signed script data structure.
        if (value >= maxScriptValue) {
            throw (new Error(`Provided ${name} (${value}) is number larger than can be safely encoded in ${byteLength} bytes in script.`));
        }
        // Throw an error if we should reject zero, and the provided value is exactly zero.
        if (!allowZero && (value === 0)) {
            throw (new Error(`Provided ${name} (${value}) is zero.`));
        }
        // Throw an error if we should reject negative values, and the provided value is negative.
        if (!allowNegative && (value < 0)) {
            throw (new Error(`Provided ${name} (${value}) is negative.`));
        }
        // Throw an error if we should reject negative values, and the provided value is negative.
        if (!allowPositive && (value > 0)) {
            throw (new Error(`Provided ${name} (${value}) is positive.`));
        }
    }
    /**
     * Validates that the provided number is a valid message timestamp to use in oracle messages.
     *
     * @param messageTimestamp   {number}   Timestamp when data was recorded by the oracle.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static async validateMessageTimestamp(messageTimestamp) {
        // Message timestamps are 4 bytes long.
        // NOTE: this restriction will cause problems in 2038, see https://en.wikipedia.org/wiki/Year_2038_problem
        const byteLength = 4;
        // Validate that the provided value is within bounds.
        await this.validateScriptIntegerBoundaries('messageTimestamp', messageTimestamp, byteLength);
    }
    /**
     * Validates that the provided number is a valid message sequence to use in oracle messages.
     *
     * @param messageSequence   {number}   Sequence number for a message in relation to all messages from the same oracle.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static async validateMessageSequence(messageSequence) {
        // Message sequences are 4 bytes long.
        const byteLength = 4;
        // Validate that the provided value is within bounds.
        await this.validateScriptIntegerBoundaries('messageSequence', messageSequence, byteLength);
    }
    /**
     * Validates that the provided number is a valid data sequence or metadata type to use in oracle messages.
     *
     * @param dataSequenceOrType   {number}   Sequence number for a data point in relation to other data messages from the same oracle if positive, or metadata type indication if negative.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static async validateDataSequenceOrType(dataSequenceOrType) {
        // Data sequence and metadata types are both 4 bytes long.
        const byteLength = 4;
        // Declared a named parameter for legibility.
        const allowNegativeNumbers = true;
        // Validate that the provided value is within bounds.
        await this.validateScriptIntegerBoundaries('dataSequenceOrType', dataSequenceOrType, byteLength, allowNegativeNumbers);
    }
    /**
     * Validates that the provided number is a valid data sequence to use in oracle messages.
     *
     * @param dataSequence   {number}   Sequence number for a data point in relation to other data messages from the same oracle.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static async validateDataSequence(dataSequence) {
        // Data sequences are 4 byte long.
        const byteLength = 4;
        // Validate that the provided value is within bounds.
        await this.validateScriptIntegerBoundaries('dataSequence', dataSequence, byteLength);
    }
    /**
     * Validates that the provided number is a valid metadata type to use in oracle messages.
     *
     * @param metadataType   {number}   Metadata type used to interpret the content of a metadata message.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static async validateMetadataType(metadataType) {
        // Metadata types 4 bytes long.
        const byteLength = 4;
        // Declared named parameters for legibility.
        const allowNegativeNumbers = true;
        const allowPositiveNumbers = false;
        // Validate that the provided value is within bounds.
        await this.validateScriptIntegerBoundaries('metadataType', metadataType, byteLength, allowNegativeNumbers, allowPositiveNumbers);
    }
    /**
     * Validates that the provided number is a valid message price to use in oracle messages.
     *
     * @param priceValue   {number}   Price of an asset measured in units per Bitcoin Cash.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static async validateMessagePrice(priceValue) {
        // Message prices are 4 bytes long.
        const byteLength = 4;
        // Validate that the provided value is within bounds.
        await this.validateScriptIntegerBoundaries('priceValue', priceValue, byteLength);
    }
    /**
     * Validates the metadata parameters for use in oracle messages.
     *
     * @param messageTimestamp     {number}       Timestamp when data was recorded by the oracle.
     * @param messageSequence      {number}       Sequence number for a message in relation to all messages from the same oracle.
     * @param dataSequenceOrType   {number}       Sequence number for a data point in relation to other data messages from the same oracle if positive, or metadata type indication if negative.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if any of the parameters are not valid for use in an oracle message.
     */
    static async validateMessageParameters(messageTimestamp, messageSequence, dataSequenceOrType) {
        // Validate the parameters.
        await this.validateMessageTimestamp(messageTimestamp);
        await this.validateMessageSequence(messageSequence);
        await this.validateDataSequenceOrType(dataSequenceOrType);
    }
    /**
    * Create an Oracle message.
    *
    * @param messageTimestamp     {number}       Timestamp when data was recorded by the oracle.
    * @param messageSequence      {number}       Sequence number for a message in relation to all messages from the same oracle.
    * @param dataSequenceOrType   {number}       Sequence number for a data point in relation to other data messages from the same oracle if positive, or metadata type indication if negative.
    * @param dataContentBin       {Uint8Array}   Binary content of the oracle message.
    *
    * @returns {Promise<Uint8Array>} The crafted OracleMessage as an Uint8Array.
    */
    static async createOracleMessage(messageTimestamp, messageSequence, dataSequenceOrType, dataContentBin) {
        // Validate the provided parameters.
        await this.validateMessageParameters(messageTimestamp, messageSequence, dataSequenceOrType);
        // Convert the parameters to binary form.
        const messageTimestampBin = libauth.numberToBinInt32LE(messageTimestamp);
        const messageSequenceBin = libauth.numberToBinInt32LE(messageSequence);
        const dataSequenceOrTypeBin = libauth.numberToBinInt32LE(dataSequenceOrType);
        // Merge the prepared data into a single byte array.
        const message = libauth.flattenBinArray([messageTimestampBin, messageSequenceBin, dataSequenceOrTypeBin, dataContentBin]);
        // Write message to log.
        debug.action(`Crafted oracle message #${messageSequenceBin}.`);
        debug.object(libauth.binToHex(message));
        // Return the message.
        return message;
    }
    /**
    * Create an Oracle data message.
    *
    * @param messageTimestamp   {number}       Timestamp when data was recorded by the oracle.
    * @param messageSequence    {number}       Sequence number for a message in relation to all messages from the same oracle.
    * @param dataSequence       {number}       Sequence number for a data point in relation to other data messages from the same oracle.
    * @param dataContentBin     {Uint8Array}   Binary content of the oracle message.
    *
    * @returns {Promise<Uint8Array>} The crafted OracleMessage as an Uint8Array.
    */
    static async createDataMessage(messageTimestamp, messageSequence, dataSequence, dataContentBin) {
        // Validate the provided dataSequence.
        // NOTE: the remaining parameters will be validated by the createOracleMessage function.
        await this.validateDataSequence(dataSequence);
        // Create and return the oracle data message.
        return this.createOracleMessage(messageTimestamp, messageSequence, dataSequence, dataContentBin);
    }
    /**
    * Create an Oracle metadata message.
    *
    * @param messageTimestamp     {number}       Timestamp when data was recorded by the oracle.
    * @param messageSequence      {number}       Sequence number for a message in relation to all messages from the same oracle.
    * @param metadataType         {number}       Metadata type used to interpret the content of a metadata message.
    * @param metadataContentBin   {Uint8Array}   Binary content of the metadata message.
    *
    * @returns {Promise<Uint8Array>} The crafted OracleMessage as an Uint8Array.
    */
    static async createMetadataMessage(messageTimestamp, messageSequence, metadataType, metadataContentBin) {
        // Validate the provided metadata type indicator.
        // NOTE: the remaining parameters will be validated by the createOracleMessage function.
        await this.validateMetadataType(metadataType);
        // Create and return the oracle data message.
        return this.createOracleMessage(messageTimestamp, messageSequence, metadataType, metadataContentBin);
    }
    /**
    * Create a PriceOracle message.
    *
    * @param messageTimestamp   {number}   Timestamp of when the data was recorded by the oracle.
    * @param messageSequence    {number}   Sequence number for a message in relation to all messages from the same oracle.
    * @param priceSequence      {number}   Sequence number for a price in relation to other price messages by the same oracle.
    * @param priceValue         {number}   Price of an asset measured in units per Bitcoin Cash.
    *
    * @returns {Promise<Uint8Array>} The crafted PriceMessage as an Uint8Array.
    */
    static async createPriceMessage(messageTimestamp, messageSequence, priceSequence, priceValue) {
        // Validate the provided parameters.
        await this.validateMessagePrice(priceValue);
        // Convert the price to binary form.
        const priceValueBin = libauth.numberToBinInt32LE(priceValue);
        // Create and return the oracle message.
        return this.createOracleMessage(messageTimestamp, messageSequence, priceSequence, priceValueBin);
    }
    /**
    * Verifies that an oracle message has the correct structure.
    *
    * @param message          {Uint8Array}   Oracle message to verify, as an Uint8Array.
    * @param expectedLength   {number}       If set, will throw errors if the message does not match the expected length in bytes.
    *
    * @returns {Promise<void>}
    * @throws an error if the message structure is invalid.
    */
    static async verifyMessageStructure(message, expectedLength = 0) {
        // Throw an error if the provided message is of the wrong type.
        if (!(message instanceof Uint8Array)) {
            throw (new Error(`Failed to parse oracle message, provided message type (${typeof message}) is not an Uint8Array.`));
        }
        // Throw an error if the provided message is too short.
        if (message.byteLength < OracleProtocol.MINIMUM_MESSAGE_LENGTH) {
            throw (new Error(`Failed to parse oracle message, provided message size (${message.byteLength}) is not large enough.`));
        }
        // Throw an error if the provided message length does not match the expected message length.
        if ((expectedLength > OracleProtocol.MINIMUM_MESSAGE_LENGTH) && (message.byteLength !== expectedLength)) {
            throw (new Error(`Failed to parse oracle message, provided message size (${message.byteLength}) does not match the expected size of ${expectedLength} bytes.`));
        }
    }
    /**
    * Parse a oracle message into individual parts.
    *
    * @param message   {Uint8Array}   Oracle message to parse, as an Uint8Array.
    *
    * @returns {Promise<OracleMessage>} An object with the following properties: messageTimestamp, messageSequence, dataSequenceOrType, dataContent.
    */
    static async parseOracleMessage(message) {
        // Verify that the provided message has a valid structure.
        await this.verifyMessageStructure(message);
        // Read the message data from the message.
        const messageTimestamp = libauth.binToNumberInt32LE(message.slice(0, 4));
        const messageSequence = libauth.binToNumberInt32LE(message.slice(4, 8));
        const dataSequenceOrType = libauth.binToNumberInt32LE(message.slice(8, 12));
        const dataContent = message.slice(12);
        // Validate that price message parts has valid formats.
        await this.validateMessageTimestamp(messageTimestamp);
        await this.validateMessageSequence(messageSequence);
        await this.validateDataSequenceOrType(dataSequenceOrType);
        // Assemble the message parts into an object.
        const parsedOracleMessage = { messageTimestamp, messageSequence, dataSequenceOrType, dataContent };
        // Write message to log.
        debug.action('Parsed an oracle message.');
        debug.object(parsedOracleMessage);
        // Return the parsed message.
        return parsedOracleMessage;
    }
    /**
    * Parse a data message into individual parts.
    *
    * @param message   {Uint8Array}   Data message to parse, as an Uint8Array.
    *
    * @returns {Promise<DataMessage>} An object with the following properties: messageTimestamp, messageSequence, dataSequence, dataContent.
    */
    static async parseDataMessage(message) {
        // Parse the message into individual parts.
        const { messageTimestamp, messageSequence, dataSequenceOrType, dataContent } = await this.parseOracleMessage(message);
        // Verify that the message is a data message.
        await this.validateDataSequence(dataSequenceOrType);
        // Assign the verified data sequence to a name variable.
        const dataSequence = dataSequenceOrType;
        // Return the parsed data message.
        return { messageTimestamp, messageSequence, dataSequence, dataContent };
    }
    /**
    * Parse a metadata message into individual parts.
    *
    * @param message   {Uint8Array}   Metadata message to parse, as an Uint8Array.
    *
    * @returns {Promise<MetadataMessage>} An object with the following properties: messageTimestamp, messageSequence, metadataType, metadataContent.
    */
    static async parseMetadataMessage(message) {
        // Parse the message into individual parts.
        const { messageTimestamp, messageSequence, dataSequenceOrType, dataContent } = await this.parseOracleMessage(message);
        // Verify that the message is a data message.
        await this.validateMetadataType(dataSequenceOrType);
        // Convert the metadata type and content to usable strings.
        const metadataType = dataSequenceOrType;
        const metadataContent = await this.getMetadataString(dataContent);
        // Return the parsed data message.
        return { messageTimestamp, messageSequence, metadataType, metadataContent };
    }
    /**
    * Parse a PriceMessage buffer into individual parts.
    *
    * @param message   {Uint8Array}   PriceMessage to parse, as an Uint8Array.
    *
    * @returns {Promise<PriceMessage>} An object with the following properties: messageTimestamp, messageSequence, priceSequence, and priceValue.
    * @throws errors if the message structure or parsed message parts are invalid.
    */
    static async parsePriceMessage(message) {
        // Price messages are 16 bytes.
        const priceMessageLength = 16;
        // Verify that the provided price message has a valid structure.
        await this.verifyMessageStructure(message, priceMessageLength);
        // Parse the oracle message.
        const { messageTimestamp, messageSequence, dataSequence, dataContent } = await this.parseDataMessage(message);
        // Assign the data sequence to a named variable.
        const priceSequence = dataSequence;
        // Parse the message price from the content of the message.
        const priceValue = await this.getPriceValue(dataContent);
        // Validate that the price itself has a valid format.
        await this.validateMessagePrice(priceValue);
        // Write additional message data to the log.
        debug.object(priceValue);
        // Return the parsed message.
        return { messageTimestamp, messageSequence, priceSequence, priceValue };
    }
    /**
     * Convert a data content into a human readable number.
     *
     * @param dataContentBin   {Uint8Array}   Binary content of the data message.
     *
     * @returns {Promise<number>} the data content as a human readable number.
     */
    static async getPriceValue(dataContentBin) {
        // Parse the message price from the content of the message.
        const decodedPriceValue = libauth.binToNumberInt32LE(dataContentBin);
        return decodedPriceValue;
    }
    /**
    * Convert a metadata content into a human readable string.
    *
    * @param metadataContentBin   {Uint8Array}   Binary content of the metadata message.
    *
    * @returns {Promise<string>} the metadata content as a human readable string.
    */
    static async getMetadataString(metadataContentBin) {
        // transform uint8Array to string
        const decodedString = new TextDecoder().decode(metadataContentBin);
        return decodedString;
    }
    /**
    * Checks if a provided oracle message is a data message.
    *
    * @param message   {Uint8Array}   Oracle message to check type of, as an Uint8Array.
    *
    * @returns {Promise<boolean>} true if the message is a data message, otherwise false.
    */
    static async isDataMessage(message) {
        // Parse the message to get the data sequence or type value.
        const { dataSequenceOrType } = await OracleData.parseOracleMessage(message);
        // Return true if this message is a data message, as indicated by the data sequence or type being positive.
        if (dataSequenceOrType > 0) {
            return true;
        }
        return false;
    }
    /**
    * Checks if a provided oracle message is a metadata message.
    *
    * @param message   {Uint8Array}   Oracle message to check type of, as an Uint8Array.
    *
    * @returns {Promise<boolean>} true if the message is a metadata message, otherwise false.
    */
    static async isMetadataMessage(message) {
        // Parse the message to get the data sequence or type value.
        const { dataSequenceOrType } = await OracleData.parseOracleMessage(message);
        // Return true if this message is a metadata message, as indicated by the data sequence or type being negative.
        if (dataSequenceOrType < 0) {
            return true;
        }
        return false;
    }
    /**
    * Sign an Oracle message.
    *
    * @param message         {Uint8Array}   Oracle message to sign.
    * @param privateKeyWIF   {string}       Private key to sign with in WIF format.
    *
    * @returns {Promise<Uint8Array>} A message signature as a Uint8Array.
    */
    static async signMessage(message, privateKeyWIF) {
        // Decode the private key WIF into a private key.
        const result = libauth.decodePrivateKeyWif(privateKeyWIF);
        // libauth returns an error string on error, so we check if an error has occurred
        if (typeof result === 'string') {
            // And we throw the error
            throw (new Error(`Could not decode passed private key wif ${privateKeyWIF} (Reason: ${result})`));
        }
        // If no error has occurred we extract the private key from the result
        const { privateKey } = result;
        // Hash the message.
        const messageHash = libauth.sha256.hash(message);
        // Sign the message.
        const signature = libauth.secp256k1.signMessageHashSchnorr(privateKey, messageHash);
        // Throw an error if the signing function returned a string, as that indicates a libauth error.
        if (typeof signature === 'string') {
            throw (new Error(`Failed to sign ${message}: ${signature}`));
        }
        // Write message to log.
        debug.action('Signed an oracle message.');
        debug.object(libauth.binToHex(signature));
        // Return the signature.
        return signature;
    }
    /**
    * Verify if a message signature is valid for a given message.
    *
    * @param message     {Uint8Array}   Oracle message to test against, as an Uint8Array.
    * @param signature   {Uint8Array}   Message signature to verify, as an Uint8Array.
    * @param publicKey   {Uint8Array}   Public key for the signature, as an Uint8Array.
    *
    * @returns {Promise<boolean>} True if the message, signature and public key is valid, otherwise false.
    */
    static async verifyMessageSignature(message, signature, publicKey) {
        try {
            // Hash the message.
            const messageHash = libauth.sha256.hash(message);
            // Verify the signature.
            const validity = libauth.secp256k1.verifySignatureSchnorr(signature, publicKey, messageHash);
            // Write message to log.
            debug.action(`Verified an oracle message signature with validity: ${validity.toString()}.`);
            // Return the validity of the message signature.
            return validity;
        }
        catch (error) {
            // Write message to log.
            debug.errors(`Failed to verify an oracle message signature: ${error}`);
            // Return false to indicate failure.
            return false;
        }
    }
    /**
     * Assembles a packet topic for use in distribution.
     *
    * @returns {Promise<Uint8Array>} the message topic as an Uint8Array.
     */
    static async createPacketTopic() {
        // Assemble a binary packet topic with the appropriate message type.
        const messageTopic = libauth.flattenBinArray([OP_RETURN, getPushDataOpcode(4), OracleProtocol.IDENTIFIER]);
        // return the assembled topic.
        return messageTopic;
    }
    /**
     * Assembles packet content to use in distribution.
     *
     * @param message     {Uint8Array}   Oracle message to distribute, as an Uint8Array.
     * @param publicKey   {Uint8Array}   Public key to distribute, as an Uint8Array.
     * @param signature   {Uint8Array}   Message signature to distribute, as an Uint8Array.
     *
     * @returns {Promise<Uint8Array>}
     */
    static async createPacketContent(message, publicKey, signature) {
        // Assemble the packet content.
        return libauth.flattenBinArray([getPushDataOpcode(message.length), message, getPushDataOpcode(publicKey.length), publicKey, getPushDataOpcode(signature.length), signature]);
    }
    /**
    * Packs up a signed oracle message for distribution.
    *
    * The format used is compatible with both ZeroMQ and OP_RETURN based distribution.
    * When used with OP_RETURN, concatenate the returned the topic and content.
    *
    * @param message     {Uint8Array}   Oracle message to distribute, as an Uint8Array.
    * @param signature   {Uint8Array}   Message signature to distribute, as an Uint8Array.
    * @param publicKey   {Uint8Array}   Public key to distribute, as an Uint8Array.
    *
    * @returns {Promise<ZeroMQMessage>} A tuple with the binary topic and content for distribution.
    */
    static async packOracleMessage(message, signature, publicKey) {
        // Create the topic and message parts separately.
        const binaryTopic = await this.createPacketTopic();
        const binaryContent = await this.createPacketContent(message, publicKey, signature);
        // Write message to log.
        debug.action('Packed an oracle message for distribution.');
        debug.object([binaryTopic, binaryContent]);
        // Return the topic and message.
        return [binaryTopic, binaryContent];
    }
    /**
    * Unpacks a signed oracle message from a distributed package.
    *
    * @param binaryPackage   {Uint8Array}   packed signed oracle message to parse, as an Uint8Array.
    *
    * @returns {Promise<SignedOracleMessage | false>} An object with the following properties: message, public key, signature, or false if unable to unpack the oracle message.
    */
    static async unpackOracleMessage(binaryPackage) {
        // Get a valid topic for oracle messages.
        const validTopic = await this.createPacketTopic();
        // Read the package topic.
        const binaryTopic = binaryPackage.slice(0, validTopic.byteLength);
        // Validate that the package topic is correct.
        if (libauth.binToHex(binaryTopic) !== libauth.binToHex(validTopic)) {
            // Write message to log.
            debug.errors('Failed to unpack message: invalid package topic.');
            // Return false to indicate failure.
            return false;
        }
        // Split the packet into parts.
        // NOTE: The packet is valid bytecode, which lets us use libauth to separate the parts.
        const parsedBytecode = libauth.decodeAuthenticationInstructions(binaryPackage.slice(validTopic.byteLength));
        // If the Bytecode is malformed, throw an error.
        if (libauth.authenticationInstructionsAreMalformed(parsedBytecode)) {
            throw (new Error('Failed to unpack message: invalid structure.'));
        }
        if (!('data' in parsedBytecode[0])) {
            throw (new Error('Failed to unpack message: message content was not pushed properly.'));
        }
        if (!('data' in parsedBytecode[1])) {
            throw (new Error('Failed to unpack message: public key was not pushed properly.'));
        }
        if (!('data' in parsedBytecode[2])) {
            throw (new Error('Failed to unpack message: signature was not pushed properly.'));
        }
        // Read the content data from the package.
        // NOTE: This skips over the lengths/push bytes.
        const message = parsedBytecode[0].data;
        const publicKey = parsedBytecode[1].data;
        const signature = parsedBytecode[2].data;
        // Assemble the signed oracle message from the content.
        const data = { message, publicKey, signature };
        // Write message to log.
        debug.action('Unpacked a distributed oracle message.');
        debug.object(data);
        // Return the parsed data.
        return data;
    }
}

/**
 * Utility function to create a string from a number, rounded to the given number of decimal places.
 *
 * @function
 *
 * @param numberToFormat {number} The number to round.
 * @param decimalPlaces  {number} The number of decimal places to show.
 *
 * @returns {string} A string of the number rounded to the given number of decimals.
 */
const formatNumberToDigits = function (numberToFormat, decimalPlaces = 0) {
    // Set the options of the Number Format object.
    const options = {
        style: 'decimal',
        minimumFractionDigits: decimalPlaces,
        maximumFractionDigits: decimalPlaces,
        useGrouping: false,
        numberingSystem: 'latn',
    };
    // Create an instance of number format using above options.
    // NOTE: We force the locale to en-GB so that the number is formatted in a javascript-friendly format with a decimal, not a comma.
    const numberFormat = new Intl.NumberFormat('en-GB', options);
    // Format the number to a string according to specification.
    const formattedAmount = numberFormat.format(numberToFormat);
    return formattedAmount;
};
/**
 * Bitcoin Cash Units Primitive.
 *
 * Support class used to validate and convert between satoshis and BCH.
 */
class Satoshis {
    //
    // Constructor and various ways to instantiate from related values
    //
    /**
     * Construct a new instance of Satoshi Units.
     *
     * @param amountInSatoshis   {number} Amount of Bitcoin Cash, in satoshis.
     * @throws {Error} if either input does not validate.
     */
    constructor(amountInSatoshis) {
        // If a number is provided...
        if (typeof amountInSatoshis === 'number') {
            // Validate the provided value.
            Satoshis.validateAmountInSatoshis(amountInSatoshis);
        }
        // Cast the amount to a bigint and set our satoshi primitive.
        // NOTE: BigInt constructor will throw when given a non-integer value.
        this.satoshis = BigInt(amountInSatoshis);
    }
    /**
     * Instantiates from Satoshi Amount.
     *
     * @param amountInSats {bigint|number} Amount of satoshis.
     *
     * @returns {Satoshis} New instance of Satoshi Units.
     */
    static fromSats(amountInSats) {
        // Create the instance
        const satoshiUnits = new Satoshis(amountInSats);
        return satoshiUnits;
    }
    /**
     * Instantiates from a BCH amount.
     *
     * @param amountInBch   {number} Amount of Bitcoin Cash, in BCH.
     *
     * @returns {Satoshis} New instance of Satoshi Units.
     */
    static fromBch(amountInBch) {
        // Validate the common unit value. Others are validated by OracleUnit instantiation.
        Satoshis.validateAmountInBch(amountInBch);
        // Get the satoshi amount
        const amountInSatoshis = Math.round(amountInBch * Satoshis.PER_BCH);
        // Create the instance
        const satoshiUnits = new Satoshis(amountInSatoshis);
        return satoshiUnits;
    }
    //
    // Computed interpretations of the underlying value
    //
    /**
     * Return the amount in satoshis (as a bigint).
     *
     * @returns {bigint} The amount in satoshis.
     */
    toSats() {
        // Return the base unit amount
        return this.satoshis;
    }
    /**
     * Return the amount in satoshis.
     *
     * @deprecated It is recommended to use toSats() instead.
     *
     * @returns {number} The amount in satoshis.
     */
    toSatoshis() {
        // Return the base unit amount
        return Number(this.satoshis);
    }
    /**
     * Return the amount in BCH.
     *
     * @returns {number} The amount in BCH.
     */
    toBch() {
        // Calculate the amount in BCH.
        const amountInBch = Number(this.satoshis) / Satoshis.PER_BCH;
        // round it to at most 8 digit string and convert back to a number
        const formattedAmountInBch = Number(formatNumberToDigits(amountInBch, 8));
        return formattedAmountInBch;
    }
    //
    // Internal validators
    //
    /**
     * Validate an amount of satoshis.
     *
     * @param amountInSatoshis {number} Amount of satoshis.
     * @throws {Error} if the input does not validate.
     */
    static validateAmountInSatoshis(amountInSatoshis) {
        // Validate as safe javascript integer
        if (!Number.isSafeInteger(amountInSatoshis)) {
            throw (new Error(`Expected satoshis to be a safe javascript integer but got ${amountInSatoshis}.`));
        }
    }
    /**
     * Validate an amount of BCH.
     *
     * @param amountInBch {number} Amount of BCH.
     * @throws {Error} if the input does not validate.
     */
    static validateAmountInBch(amountInBch) {
        // Validate as finite javascript number
        if (!Number.isFinite(amountInBch)) {
            throw (new Error(`Expected amountInBch to be a finite javascript number but got ${amountInBch}.`));
        }
        // Convert to an 8-digit amount for a round-trip test.
        const BchWith8Digits = Number(formatNumberToDigits(amountInBch, 8));
        // Check if the 8-digit amount is equal to the original amount
        if (BchWith8Digits !== amountInBch) {
            throw (new Error(`Expected amountInBch amount to be a number with at most 8 decimal digits but got ${amountInBch}`));
        }
    }
}
// ...
Satoshis.PER_BCH = 100000000;
/**
 * Oracle Units Primitive.
 *
 * When working with a price oracle, the units are not always intuitive, and it is easy to make mistakes in
 * rounding, integer requirements, and other subtle details. This class increases both convenience
 * and safety when working with values and prices related to a price oracle.
 */
class OracleUnits {
    //
    // Constructor and various ways to instantiate from related values
    //
    /**
     * Construct a new instance of Oracle Units.
     *
     * @param amountInOracleUnits      {number} Amount of oracle units.
     * @param oracleUnitsPerCommonUnit {number} Scaling between oracle and common units. Equivalent to "attestation scaling" in the oracle specification.
     * @throws {Error} if either input does not validate.
     */
    constructor(amountInOracleUnits, oracleUnitsPerCommonUnit) {
        // Validate that the provided values are both strictly in oracle specification.
        // Note that the inconvenient strict requirement is important to avoid hiding both major and minor bugs.
        // For example, accepting non-integers and silently rounding them will create a disconnect between user
        // expectations and reality.
        // Alternatively, accepting and storing non-integers leads to undefined behavior from the perspective
        // of the price oracle specification.
        OracleUnits.validateAmountInOracleUnits(amountInOracleUnits);
        OracleUnits.validateOracleUnitsPerCommonUnit(oracleUnitsPerCommonUnit);
        // Assign the validated inputs to the instance
        this.oracleUnits = amountInOracleUnits;
        this.oracleUnitsPerCommonUnit = oracleUnitsPerCommonUnit;
    }
    /**
     * Instantiates from a Common Unit Amount.
     *
     * @param commonUnits              {number} The common units amount.
     * @param oracleUnitsPerCommonUnit {number} Scaling between oracle and common units. Equivalent to "attestation scaling" in the oracle specification.
     *
     * @returns {OracleUnits} New instance of Oracle Units.
     */
    static fromCommonUnits(commonUnits, oracleUnitsPerCommonUnit) {
        // Validate the common unit value. Others are validated by OracleUnit instantiation.
        OracleUnits.validateCommonUnitsAmount(commonUnits);
        // Get the (rounded) integer oracle units
        const oracleUnitAmount = Math.round(commonUnits * oracleUnitsPerCommonUnit);
        // Create the instance
        const oracleUnits = new OracleUnits(oracleUnitAmount, oracleUnitsPerCommonUnit);
        return oracleUnits;
    }
    /**
     * Instantiates from a whole (integer) satoshi amount.
     *
     * @param satoshis                 {number} The whole (integer) satoshi amount.
     * @param oracleUnitsPerCommonUnit {number} Scaling between oracle and common units. Equivalent to "attestation scaling" in the oracle specification.
     * @param priceInOracleUnitsPerBch {number} The Price (in Oracle Units per BCH) to use to convert from satoshis
     *
     * @returns {OracleUnits} New instance of Oracle Units.
     */
    static fromSatoshis(satoshis, oracleUnitsPerCommonUnit, priceInOracleUnitsPerBch) {
        // Validate the satoshi value.
        Satoshis.validateAmountInSatoshis(satoshis);
        // Validate the price. Others are validated by OracleUnit instantiation.
        OracleUnits.validatePriceInOracleUnitsPerBch(priceInOracleUnitsPerBch);
        // Convert the satoshis to BCH.
        const amountInSatoshis = new Satoshis(satoshis);
        const amountInBch = amountInSatoshis.toBch();
        // Calculate the unit value
        const amountInOracleUnits = Math.round(amountInBch * priceInOracleUnitsPerBch);
        // Create the instance
        const oracleUnits = new OracleUnits(amountInOracleUnits, oracleUnitsPerCommonUnit);
        return oracleUnits;
    }
    /**
     * Instantiates from a BCH Amount.
     *
     * @param amountInBch                      {number} The BCH amount.
     * @param oracleUnitsPerCommonUnit {number} Scaling between oracle and common units. Equivalent to "attestation scaling" in the oracle specification.
     * @param priceInOracleUnitsPerBch {number} The Price (in Oracle Units per BCH) to use to convert from Satoshis
     *
     * @returns {OracleUnits} New instance of Oracle Units.
     */
    static fromBch(amountInBch, oracleUnitsPerCommonUnit, priceInOracleUnitsPerBch) {
        // Validate the BCH amount. Others are validated by OracleUnit instantiation.
        Satoshis.validateAmountInBch(amountInBch);
        // Validate the price. Others are validated by OracleUnit instantiation.
        OracleUnits.validatePriceInOracleUnitsPerBch(priceInOracleUnitsPerBch);
        // Calculate the unit amount
        const oracleUnitAmount = Math.round(amountInBch * priceInOracleUnitsPerBch);
        // Create the instance
        const oracleUnits = new OracleUnits(oracleUnitAmount, oracleUnitsPerCommonUnit);
        return oracleUnits;
    }
    //
    // Computed interpretations of the underlying value
    //
    /**
     * Return the amount in Oracle Units.
     *
     * @returns {number} The amount in Oracle Units.
     */
    toOracleUnits() {
        // Return the base unit amount
        return this.oracleUnits;
    }
    /**
     * Return the amount in Common Units.
     *
     * @returns {number} The amount in Common Units.
     */
    toCommonUnits() {
        // Get the full precision value
        const fullPrecisionCommonUnits = this.oracleUnits / this.oracleUnitsPerCommonUnit;
        return fullPrecisionCommonUnits;
    }
    /**
     * Return the amount in common units, formatted as a string with configurable decimal points.
     *
     * @param roundToDigits {number | 'round_to_display'} Directive to format with general-rounding or display-rounding.
     *
     * @returns {string} The common units value as a formatted string.
     */
    toCommonUnitsFormatted(roundToDigits = 'round_to_display') {
        // Get the full precision value
        const fullPrecisionCommonUnits = this.oracleUnits / this.oracleUnitsPerCommonUnit;
        // Figure out how many digits to round
        let finalRoundingDigits;
        // Interpret the overloaded argument to determine how many digits to round
        if (roundToDigits === 'round_to_display') {
            // Use the internal heuristic for number of digits to preserve.
            // Note that if you follow the math on this formatting, it *seems* to do nothing, but it
            // overcomes the cases where a calculation in floating point sometimes results in stray very small amounts.
            finalRoundingDigits = this.getDecimalPlacesForCommonUnitDisplay();
        }
        else {
            // By default, use the input as just a number.
            finalRoundingDigits = roundToDigits;
        }
        // Format the number to the specified digits
        const commonUnitsFormatted = formatNumberToDigits(fullPrecisionCommonUnits, finalRoundingDigits);
        return commonUnitsFormatted;
    }
    /**
     * Convert the amount to whole Satoshis, calculated using a given price in Oracle Units.
     *
     * @param priceInOracleUnitsPerBch {number} The Price (in Oracle Units per BCH) to use to convert from Satoshis
     *
     * @returns {number} The amount in Satoshis.
     */
    toSatoshis(priceInOracleUnitsPerBch) {
        // Validate the price.
        OracleUnits.validatePriceInOracleUnitsPerBch(priceInOracleUnitsPerBch);
        // Calculate the oracle price in common units (BCH).
        const amountInBch = (this.oracleUnits / priceInOracleUnitsPerBch);
        // Convert the amount in BCH to a satoshi value.
        // NOTE: We round to a fixed number of decimals to ensure a valid BCH value.
        const satoshis = Satoshis.fromBch(Number(formatNumberToDigits(amountInBch, 8)));
        return satoshis.toSatoshis();
    }
    /**
     * Convert the amount to BCH, calculated using a given price in Oracle Units.
     *
     * @param priceInOracleUnitsPerBch {number} The Price (in Oracle Units per Bch) to use to convert from Satoshis
     *
     * @returns {number} The amount in BCH.
     */
    toBch(priceInOracleUnitsPerBch) {
        // Validate the price.
        OracleUnits.validatePriceInOracleUnitsPerBch(priceInOracleUnitsPerBch);
        // Calculate the oracle price in common units (BCH).
        const amountInBch = (this.oracleUnits / priceInOracleUnitsPerBch);
        // NOTE: We round to a fixed number of decimals to ensure a valid BCH value.
        const satoshis = Satoshis.fromBch(Number(formatNumberToDigits(amountInBch, 8)));
        return satoshis.toBch();
    }
    //
    // Internal utilities
    //
    /**
     * Get the conventional number of decimal places that should be used when displaying the amount in Common Units.
     *
     * @returns {number} Number of decimal places that should be used when displaying in Common Units.
     */
    getDecimalPlacesForCommonUnitDisplay() {
        // Determine the number of decimal places by checking the length of the unit conversion (as a string) and subtracting one from it.
        // Note that this is a practical heuristic that works well enough by experimentation.
        const decimalPlaces = (this.oracleUnitsPerCommonUnit.toString().length - 1);
        return decimalPlaces;
    }
    //
    // Internal validators
    //
    /**
     * Validate an amount of oracle units.
     *
     * @param oracleUnitsAmount {number} Amount of oracle units.
     * @throws {Error} if the input does not match price oracle specification.
     */
    static validateAmountInOracleUnits(oracleUnitsAmount) {
        // Validate as safe javascript integer
        if (!Number.isSafeInteger(oracleUnitsAmount)) {
            throw (new Error(`Expected oracleUnitsAmount to be a safe javascript integer but got ${oracleUnitsAmount}.`));
        }
    }
    /**
     * Validate oracleUnitsPerCommonUnit, also known as attestation scaling according to price oracle specification.
     *
     * @param oracleUnitsPerCommonUnit {number} Scaling between oracle and common units. Equivalent to "attestation scaling" in the oracle specification.
     * @throws {Error} if the input does not match price oracle specification.
     */
    static validateOracleUnitsPerCommonUnit(oracleUnitsPerCommonUnit) {
        // Validate as safe javascript integer
        if (!Number.isSafeInteger(oracleUnitsPerCommonUnit)) {
            throw (new Error(`Expected oracleUnitsPerCommonUnit to be a safe javascript integer but got ${oracleUnitsPerCommonUnit}.`));
        }
        // Validate as positive
        if (!(oracleUnitsPerCommonUnit > 0)) {
            throw (new Error(`Expected oracleUnitsPerCommonUnit to be positive but got ${oracleUnitsPerCommonUnit}.`));
        }
    }
    /**
     * Validate an amount of common units.
     *
     * @param commonUnitsAmount {number} Amount of common units.
     * @throws {Error} if the input does not validate.
     */
    static validateCommonUnitsAmount(commonUnitsAmount) {
        // Validate as a finite javascript number
        if (!Number.isFinite(commonUnitsAmount)) {
            throw (new Error(`Expected commonUnitsAmount to be a finite javascript Number but got ${commonUnitsAmount}.`));
        }
    }
    /**
     * Validate an oracle price.
     *
     * @param oracleUnitsPerBch {number} Price as oracle units per BCH.
     * @throws {Error} if the input does not match price oracle specification.
     */
    static validatePriceInOracleUnitsPerBch(oracleUnitsPerBch) {
        // Validate as safe javascript integer
        if (!Number.isSafeInteger(oracleUnitsPerBch)) {
            throw (new Error(`Expected oracleUnitsPerBch to be a safe javascript integer but got ${oracleUnitsPerBch}.`));
        }
        // Validate as positive
        if (!(oracleUnitsPerBch > 0)) {
            throw (new Error(`Expected oracleUnitsPerBch to be positive but got ${oracleUnitsPerBch}.`));
        }
    }
}

exports.OracleData = OracleData;
exports.OracleProtocol = OracleProtocol;
exports.OracleUnits = OracleUnits;
exports.Satoshis = Satoshis;
