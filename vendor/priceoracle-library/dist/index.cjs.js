'use strict';

Object.defineProperty(exports, '__esModule', { value: true });

var libauth = require('@bitauth/libauth');
var debugLog = require('debug');
var jsonArraybufferReviver = require('json-arraybuffer-reviver');
var zeromq = require('zeromq');
var asyncMutex = require('async-mutex');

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

// Import the debug logging facility.
// Set up concurrency locks for zmq socket send (enqueue-ing) / receive (dequeue-ing)
const sendLock = new asyncMutex.Mutex();
const requestLock = new asyncMutex.Mutex();
/**
 * Oracle Network Management Class
 */
class OracleNetwork {
    /**
     * Getter used to craft consistent socket urls.
     *
     * @param address   {string}     a hostname or IP address.
     * @param port      {number}     a port number.
     *
     * @returns {string} a socket url in the form of tcp://address:port
     */
    static getSocketUrl(address, port) {
        // Craft a socket URL from the parameters provided.
        return `tcp://${address}:${port}`;
    }
    /**
     * Handler for incoming packets.
     *
     * @param callback  {function}   a function that will handle incoming packets, taking topic and content as function parameters.
     * @param address   {string}     a hostname or IP address which the broadcast socket will bind to.
     * @param port      {number}     a port number which the broadcast socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static async receiveBroadcastPackets(callback, address, port) {
        // Craft the socket url.
        const socketUrl = this.getSocketUrl(address, port);
        // Initialize a packet counter.
        this.broadcastedPacketCounter = 0;
        // Initialize list of broadcast reconnection status, if necessary.
        if (!this.shouldReconnectWithBroadcast) {
            this.shouldReconnectWithBroadcast = {};
        }
        // Initialize a boolean controlling when to stop listening to broadcasts for this socketUrl.
        this.shouldReconnectWithBroadcast[socketUrl] = true;
        // Continuously reconnect and listen to relay until toggled off.
        while (this.shouldReconnectWithBroadcast[socketUrl]) {
            // Create a subscriber socket.
            this.broadcastSubscriber[socketUrl] = new zeromq.Subscriber();
            // Start accepting connections from peers who want their price messages relayed.
            await this.broadcastSubscriber[socketUrl].connect(socketUrl);
            // Subscribe to all messages.
            await this.broadcastSubscriber[socketUrl].subscribe();
            // Log that we are now listening for broadcasted messages.
            debug.action(`Listening for broadcasted messages on ${address}:${port}.`);
            // Wrap in try-catch to ensure that errors does not interrupt service.
            try {
                // Iterate over incoming packets until the connection is broken.
                for await (const [topic, content] of this.broadcastSubscriber[socketUrl]) {
                    // Increase the packet counter.
                    this.broadcastedPacketCounter += 1;
                    // Log that we have received a packet.
                    debug.network(`Received broadcasted packet #${this.broadcastedPacketCounter} with topic ${topic}.`);
                    debug.object(content);
                    try {
                        // Parse the received packet.
                        const parsedContent = await OracleData.unpackOracleMessage(libauth.hexToBin(`${topic}${content}`));
                        // Send the packet topic and content to the callback function.
                        await callback(topic.toString(), parsedContent);
                    }
                    catch (error) {
                        // Log that we failed to process this packet.
                        debug.warning(`Failed to process broadcasted packet #${this.broadcastedPacketCounter} with topic ${topic}.`);
                    }
                }
                // Write a notification that the connection was terminated.
                debug.network('Socket used in receivePackets() was closed.');
            }
            catch (error) {
                // Do nothing and continue to receive packets.
                debug.warning('Failed to continue processing data in receivePackets()');
            }
            // If we should reconnect..
            if (this.shouldReconnectWithBroadcast[socketUrl]) {
                // Log that reconnection will be attempted soon.
                debug.network(`Attempting to restore connection with ${address}:${port} in order to listen to broadcasts in 250ms.`);
                // Wait 250ms to prevent excessively rapid reconnection.
                await new Promise((resolve) => setTimeout(resolve, 250));
            }
        }
    }
    /**
     * Creates a network connection and registers a callback to handle broadcasted messages.
     *
     * @param callback  {function}   a function that will handle incoming packets, taking topic and content as function parameters.
     * @param address   {string}     a hostname or IP address which the broadcast socket will bind to.
     * @param port      {number}     a port number which the broadcast socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static async listenToBroadcasts(callback, address, port = OracleProtocol.PORT_BROADCAST) {
        // Craft a socket URL from the parameters provided.
        const socketUrl = this.getSocketUrl(address, port);
        // Initialize broadcastSubscriber list, if necessary.
        if (!this.broadcastSubscriber) {
            this.broadcastSubscriber = {};
        }
        // Verify that we are not already listening for message from this oracle.
        if (this.broadcastSubscriber[socketUrl]) {
            throw (new Error('Cannot register for broadcast messages from the same oracle multiple times.'));
        }
        // Start listening to broadcasted messages.
        this.receiveBroadcastPackets(callback, address, port);
    }
    /**
     * Shuts down the network connection listening to broadcasted packages for a given address and port.
     *
     * @param address   {string}     a hostname or IP address which the broadcast socket will bind to.
     * @param port      {number}     a port number which the broadcast socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static async stopListeningToBroadcasts(address, port = OracleProtocol.PORT_BROADCAST) {
        // Craft a socket URL from the parameters provided.
        const socketUrl = this.getSocketUrl(address, port);
        // Log a warning if there is no broadcast connection to stop listening to.
        if (!this.shouldReconnectWithBroadcast[socketUrl]) {
            debug.warning(`Cannot disable listening for broadcasted messages on ${socketUrl} when not active.`);
            return;
        }
        // Log that we will no longer listen to relayed messages.
        debug.action(`Shutting down connection listening to broadcasted messages from ${socketUrl}.`);
        // Set the reconnection flag to false to prevent automatic reconnections.
        this.shouldReconnectWithBroadcast[socketUrl] = false;
        // Close the socket.
        this.broadcastSubscriber[socketUrl].close();
        // Remove the reference to the broadcast socket.
        delete this.broadcastSubscriber[socketUrl];
    }
    /**
     * Creates and binds a broadcast socket to the network parameters.
     *
     * @param address   {string}   a hostname or IP address which the broadcast socket will bind to.
     * @param port      {number}   a port number which the broadcast socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static async setupBroadcasting(address = OracleProtocol.ADDRESS_ANY, port = OracleProtocol.PORT_BROADCAST) {
        // Verify that we have not already enabled broadcasting.
        if (this.broadcastPublisher) {
            throw (new Error('Cannot setup broadcasting when already active.'));
        }
        // Craft a socket URL from the parameters provided.
        const socketUrl = this.getSocketUrl(address, port);
        try {
            // Create a publisher socket.
            this.broadcastPublisher = new zeromq.Publisher();
            // Bind to the address and port configured.
            await this.broadcastPublisher.bind(socketUrl);
            // Log that we are now setup to broadcast messages.
            debug.action(`Prepared channel to broadcast messages on ${address}:${port}.`);
        }
        catch (error) {
            // Throw an error message explaining that we failed to set up the broadcast socket.
            throw (new Error(`Failed to create broadcast socket on ${socketUrl}. (${error.toString()})`));
        }
    }
    /**
     * Tears down broadcasting support and release related resources.
     *
     * @param address   {string}   a hostname or IP address which the broadcast socket is bound to.
     * @param port      {number}   a port number which the broadcast socket is bound to.
     *
     * @returns {Promise<void>}
     */
    static async shutdownBroadcasting(address = OracleProtocol.ADDRESS_ANY, port = OracleProtocol.PORT_BROADCAST) {
        // Verify that we have have enabled broadcasting.
        if (!this.broadcastPublisher) {
            debug.warning('Ignoring request to shut down inactive broadcasting as broadcasting is not active.');
            return;
        }
        // Craft a socket URL from the parameters provided.
        const socketUrl = this.getSocketUrl(address, port);
        try {
            // Close the broadcast published socket.
            this.broadcastPublisher.close();
            // Delete the reference to the socket.
            delete this.broadcastPublisher;
            // Log that we are now setup to broadcast messages.
            debug.action(`Shut down channel to broadcast messages for ${address}:${port}.`);
        }
        catch (error) {
            // Throw an error message explaining that we failed to take down the broadcast socket.
            throw (new Error(`Failed to shut down broadcast socket for ${socketUrl}. (${error.toString()})`));
        }
    }
    /**
     * Distributes a message with a given topic to connected peers.
     *
     * @param topic     {string}   topic for the message.
     * @param content   {string}   content of the message.
     *
     * @return  {Promise<void>}
     */
    static async broadcast(topic, content) {
        // Verify that we have initialize a broadcast connection.
        if (!this.broadcastPublisher) {
            throw (new Error('Cannot broadcast before initializing a broadcast connection.'));
        }
        // Get a mutex to prevent concurrent attempts to send to the socket.
        const unlockSend = await sendLock.acquire();
        try {
            // Log that we're broadcasting a message.
            debug.network(`Broadcasting a '${topic}' message.`);
            debug.object(content);
            // Send the broadcast message to the socket.
            return await this.broadcastPublisher.send([topic, content]);
        }
        catch (error) {
            // Re-throw error with additional context.
            throw (new Error(`Failed to broadcast the '${topic}' message: ${error}`));
        }
        finally {
            // Always release the lock
            unlockSend();
        }
    }
    /**
     * Distributes a price message to our connected peers.
     *
     * @param message     {Uint8Array}   price message to distribute, as a Uint8Array.
     * @param signature   {Uint8Array}   message signature to verify, as a Uint8Array.
     * @param publicKey   {Uint8Array}   public key for the signature, as a Uint8Array.
     *
     * @return {Promise<void>}
     */
    static async broadcastPriceMessage(message, signature, publicKey) {
        // create the topic and content to broadcast.
        const broadcastTopic = libauth.binToHex(await OracleData.createPacketTopic());
        const broadcastContent = libauth.binToHex(await OracleData.createPacketContent(message, publicKey, signature));
        // Return the broadcast promise.
        return this.broadcast(broadcastTopic, broadcastContent);
    }
    /**
     * Creates and binds a relay socket to the network parameters.
     *
     * @param address   {string}   a hostname or IP address which the relay socket will bind to.
     * @param port      {number}   a port number which the relay socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static async setupRelay(address, port = OracleProtocol.PORT_RELAY) {
        // Craft a socket URL from the parameters provided.
        const socketUrl = this.getSocketUrl(address, port);
        // Initialize relayPublishers list, if necessary.
        if (!this.relayPublishers) {
            this.relayPublishers = {};
        }
        // Verify that we are not already relaying messages to this oracle.
        if (this.relayPublishers[socketUrl]) {
            throw (new Error('Cannot setup to relay messages to the same oracle multiple times.'));
        }
        try {
            // Create a publisher socket.
            this.relayPublishers[socketUrl] = new zeromq.Publisher();
            // Bind to the address and port configured.
            await this.relayPublishers[socketUrl].connect(socketUrl);
            // Log that we are now setup to relay messages.
            debug.action(`Prepared channel to relay messages to ${address}:${port}.`);
        }
        catch (error) {
            // Throw an error message explaining that we failed to set up the broadcast socket.
            throw (new Error(`Failed to create relay socket on ${socketUrl}. (${error.toString()})`));
        }
    }
    /**
     * Tears down support for relaying messages to peers.
     *
     * @param address   {string}   a hostname or IP address which the relay socket is bound to.
     * @param port      {number}   a port number which the relay socket is bound to.
     *
     * @returns {Promise<void>}
     */
    static async shutdownRelay(address, port = OracleProtocol.PORT_RELAY) {
        // Craft a socket URL from the parameters provided.
        const socketUrl = this.getSocketUrl(address, port);
        // Initialize relayPublishers list, if necessary.
        if (!this.relayPublishers) {
            this.relayPublishers = {};
        }
        // Verify that we are actually relaying messages to this oracle.
        if (!this.relayPublishers[socketUrl]) {
            throw (new Error('Cannot shut down relay of messages for an oracle we are not relaying to.'));
        }
        try {
            // Shut down the network connection.
            this.relayPublishers[socketUrl].close();
            // Delete the reference to the socket.
            delete this.relayPublishers[socketUrl];
            // Log that we are now setup to relay messages.
            debug.action(`Shut down channel to relay messages to ${address}:${port}.`);
        }
        catch (error) {
            // Throw an error message explaining that we failed to set up the broadcast socket.
            throw (new Error(`Failed to shut down relay socket on ${socketUrl}. (${error.toString()})`));
        }
    }
    /**
     * Creates a network connection and registers a callback to handle relayed messages.
     *
     * @param callback  {function}   a function that will handle incoming packets, taking topic and content as function parameters.
     * @param address   {string}     a hostname or IP address which the relay socket will bind to.
     * @param port      {number}     a port number which the relay socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static async listenToRelays(callback, address = OracleProtocol.ADDRESS_LOCAL, port = OracleProtocol.PORT_RELAY) {
        // Craft a socket URL from the parameters provided.
        const socketUrl = this.getSocketUrl(address, port);
        // Throw an error if we have already set up listening to relays.
        if (this.relaySubscriber) {
            throw (new Error('Cannot enable listening for relay messages when already active.'));
        }
        // Initialize a packet counter.
        this.relayedPacketCounter = 0;
        // Initialize a boolean controlling when to stop listening to relays.
        this.shouldReconnectWithRelays = true;
        // Continuously reconnect and listen to relay until toggled off.
        while (this.shouldReconnectWithRelays) {
            // Create a subscriber socket.
            this.relaySubscriber = new zeromq.Subscriber();
            // Start accepting connections from peers who want their messages relayed.
            await this.relaySubscriber.bind(socketUrl);
            // Subscribe to all messages.
            await this.relaySubscriber.subscribe();
            // Log that we are now listening for relayed messages.
            debug.action(`Listening for relayed messages on ${address}:${port}.`);
            // Wrap in try-catch to ensure that errors does not interrupt service.
            try {
                // Iterate over incoming packets until the connection is broken.
                for await (const [topic, content] of this.relaySubscriber) {
                    // Increase the packet counter.
                    this.relayedPacketCounter += 1;
                    // Log that we have received a packet.
                    debug.network(`Received relayed packet #${this.relayedPacketCounter} with topic ${topic}.`);
                    debug.object(content);
                    try {
                        // Parse the request.
                        const parsedContent = await OracleData.unpackOracleMessage(libauth.hexToBin(`${topic}${content}`));
                        // Send the packet topic and content to the callback function.
                        await callback(topic.toString(), parsedContent);
                    }
                    catch (error) {
                        // Log that we failed to process this packet.
                        debug.warning(`Failed to process relayed packet #${this.relayedPacketCounter} with topic ${topic}.`);
                    }
                }
                // Write a notification that the connection was terminated.
                debug.network('Socket used in listenToRelays() was closed.');
            }
            catch (error) {
                // Do nothing and continue to receive packets.
                debug.warning('Failed to continue processing data in listenToRelays()');
            }
            // If we should reconnect..
            if (this.shouldReconnectWithRelays) {
                // Disconnect the socket before we try to reconnect.
                // If we don't disconnect, this socket instance will still be bound to the port.
                // This can cause issues when we try to reconnect, resulting in an 'address already in use' error.
                this.relaySubscriber.close();
                // Delete the reference to the socket.
                delete this.relaySubscriber;
                // Log that reconnection will be attempted soon.
                debug.network('Attempting to restore connection in order to listen to relays in 250ms.');
                // Wait 250ms to prevent excessively rapid reconnection.
                await new Promise((resolve) => setTimeout(resolve, 250));
            }
        }
    }
    /**
     * Shuts down the network connection listening to relayed packages.
     *
     * @returns {Promise<void>}
     */
    static async stopListeningToRelays() {
        // Log a warning if there is no relay connection to stop listening to.
        if (!this.relaySubscriber || !this.shouldReconnectWithRelays) {
            debug.warning('Ignoring request to stop listening to relays as relay listener is not active.');
            return;
        }
        // Log that we will no longer listen to relayed messages.
        debug.action('Shutting down connection listening to relayed messages.');
        // Set the reconnection flag to false to prevent automatic reconnections.
        this.shouldReconnectWithRelays = false;
        // Close the socket.
        this.relaySubscriber.close();
        // Delete the reference to the relay socket.
        delete this.relaySubscriber;
    }
    /**
     * Relays a message with a given topic to connected relay peers.
     *
     * @param topic     {string}   topic for the message.
     * @param content   {string}   content of the message, as a triple of message/publicKey/signature.
     *
     * @throws {Error} If any of the relay messages fail to send.
     *
     * @return {Promise<Array<void>>} A Promise.all() containing each relay send result.
     */
    static async relay(topic, content) {
        // Verify that we have initialize a broadcast connection.
        if (!this.relayPublishers) {
            throw (new Error('Cannot broadcast before initializing a broadcast connection.'));
        }
        // Log that we're broadcasting a message.
        debug.network(`Relaying a '${topic}' message.`);
        debug.object(content);
        // Create a list to track relay promises.
        const relayPromises = [];
        // For each connected relay peer..
        for (const relayPublisher in this.relayPublishers) {
            // .. relay the message.
            relayPromises.push(this.relayPublishers[relayPublisher].send([topic, content]));
        }
        // Return the relay promises.
        return Promise.all(relayPromises);
    }
    /**
     * Relays a price message to our connected relay peers.
     *
     * @param message     {Uint8Array}   price message to relay, as a Uint8Array.
     * @param signature   {Uint8Array}   message signature to verify, as a Uint8Array.
     * @param publicKey   {Uint8Array}   public key for the signature, as a Uint8Array.
     *
     * @throws {Error} If any of the price relay messages fail to send.
     *
     * @return {Promise<Array<void>>} A Promise.all() containing each relay send result.
     */
    static async relayPriceMessage(message, signature, publicKey) {
        // create the topic and content to relay.
        const relayTopic = libauth.binToHex(await OracleData.createPacketTopic());
        const relayContent = libauth.binToHex(await OracleData.createPacketContent(message, publicKey, signature));
        // Return the broadcast promise.
        return this.relay(relayTopic, relayContent);
    }
    /**
     * Creates and initializes an incoming request socket.
     *
     * @param callback  {function}   a function that will handle incoming requests, taking content as function parameter.
     * @param address   {string}     a hostname or IP address which the request socket will bind to.
     * @param port      {number}     a port number which the request socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static async listenToRequests(callback, address = OracleProtocol.ADDRESS_ANY, port = OracleProtocol.PORT_REQUEST) {
        // Throw an error if we have already set up listening to requests.
        if (this.routerSocket) {
            throw (new Error('Cannot enable listening for request messages when reply socket is already active.'));
        }
        // Craft a socket URL from the parameters provided.
        const socketUrl = this.getSocketUrl(address, port);
        // Initialize a packet counter.
        this.requestPacketCounter = 0;
        // Initialize a boolean controlling when to stop listening for requests.
        this.shouldReconnectWithRequests = true;
        // Continuously reconnect and listen to requests until toggled off.
        while (this.shouldReconnectWithRequests) {
            // Create a reply socket.
            this.routerSocket = new zeromq.Router();
            // Start accepting connections from peers who want request data.
            await this.routerSocket.bind(socketUrl);
            // Log that we are now setup to get requests.
            debug.action(`Listening for requests on ${address}:${port}.`);
            // Wrap in try-catch to ensure that errors does not interrupt service.
            try {
                // Iterate over incoming requests until the connection is broken.
                for await (const [reqId, delimiter, content] of this.routerSocket) {
                    // Increase the packet counter.
                    this.requestPacketCounter += 1;
                    // Log that we have received a packet.
                    debug.network(`Received request packet #${this.requestPacketCounter}.`);
                    debug.object(content);
                    try {
                        // Parse the request.
                        const parsedContent = JSON.parse(content.toString(), jsonArraybufferReviver.reviver);
                        // Send the packet topic and content to the callback function.
                        await callback(reqId, delimiter, parsedContent);
                    }
                    catch (error) {
                        // Log that we failed to process this packet.
                        debug.warning(`Failed to process request packet #${this.requestPacketCounter}.`);
                    }
                }
                // Write a notification that the connection was terminated.
                debug.network('Socket used in listenToRequests() was closed.');
            }
            catch (error) {
                // Do nothing and continue to receive packets.
                debug.warning('Failed to continue processing data in listenToRequests()');
            }
            // If we should reconnect..
            if (this.shouldReconnectWithRequests) {
                // Clean up the router socket if it still exists (Hasn't been deleted by stopListeningToRequests())
                if (this.routerSocket) {
                    // Disconnect the socket before we try to reconnect.
                    // If we don't disconnect, this socket instance will still be bound to the port.
                    // This can cause issues when we try to reconnect, resulting in an 'address already in use' error.
                    this.routerSocket.close();
                    // Delete the reference to the socket.
                    delete this.routerSocket;
                }
                // Log that reconnection will be attempted soon.
                debug.network('Attempting to restore connection in order to listen to requests in 250ms.');
                // Wait 250ms to prevent excessively rapid reconnection.
                await new Promise((resolve) => setTimeout(resolve, 250));
            }
        }
    }
    /**
     * Shuts down the network connection listening to request packages.
     *
     * @returns {Promise<void>}
     */
    static async stopListeningToRequests() {
        // Log a warning if there is no request connection to stop listening to.
        if (!this.routerSocket || !this.shouldReconnectWithRequests) {
            debug.warning('Ignoring request to stop listening for requests as we are not listening for requests.');
            return;
        }
        // Log that we will no longer listen to request messages.
        debug.action('Shutting down connection listening to request messages.');
        // Set the reconnection flag to false to prevent automatic reconnections.
        this.shouldReconnectWithRequests = false;
        // Close the socket.
        this.routerSocket.close();
        // Delete the reference to the request socket.
        delete this.routerSocket;
    }
    /**
     * Sends a request for data to an oracle peer.
     *
     * @param content        {any}      the request content, as an entity that can be JSON stringified.
     * @param address        {string}   a hostname or IP address which to send the request to.
     * @param port           {number}   a port number which the request will be sent on.
     * @param sendTimeout    {number}   number of milliseconds to wait when trying to send before considering the request failed.
     * @param receiveTimeout {number}   number of milliseconds to wait for a response before considering the request failed.
     *
     * NOTE: Timeout settings are not updated on subsequent requests, even if changed, as we re-use existing connections to keep down latency.
     *
     * @returns {Promise<any>} the response of the request.
     */
    static async request(content, address, port = OracleProtocol.PORT_REQUEST, sendTimeout = OracleProtocol.DEFAULT_SEND_TIMEOUT, receiveTimeout = OracleProtocol.DEFAULT_RECEIVE_TIMEOUT) {
        // Get a mutex to prevent concurrent attempts to create or send to the socket.
        const unlockRequest = await requestLock.acquire();
        try {
            // Craft a socket URL from the parameters provided.
            const socketUrl = this.getSocketUrl(address, port);
            // Initialize request socket list, if necessary.
            if (!this.requestSockets) {
                this.requestSockets = {};
            }
            // Initialize request socket, if necessary.
            if (!this.requestSockets[socketUrl]) {
                // Create the socket.
                this.requestSockets[socketUrl] = new zeromq.Request({ sendTimeout, receiveTimeout });
                try {
                    // Create and await a promise to connect to the socket.
                    // This promise will:
                    // 		- Resolve: If the socket connects.
                    // 		- Reject: If the socket connection times out.
                    // 		- Reject: If the socket fails to attempt to connect
                    // NOTE: If the connection successfully attempts to connect, but fails to connect, we wait for the timeout to reject. ZMQ does not provide an event for connection errors. ZMQ Events: https://zeromq.github.io/zeromq.js/types/Event.html
                    await new Promise((resolve, reject) => {
                        // Create a timeout that rejects the promise if the socket connection times out.
                        const connectionTimeout = setTimeout(() => {
                            reject(new Error('Socket connection timed out'));
                        }, 10000);
                        // Create a listener to resolve the promise when the socket connects.
                        this.requestSockets[socketUrl].events.on('connect', () => {
                            // Clear the connection timeout
                            clearTimeout(connectionTimeout);
                            // Resolve the promise.
                            resolve(undefined);
                        });
                        // Connect with the peer.
                        // NOTE: This will trigger the connect listener if the connection is successful.
                        this.requestSockets[socketUrl].connect(socketUrl);
                    });
                }
                catch (error) {
                    // Create and await a promise to clean up the socket.
                    // This ensures that this socket is completely cleaned up before we try to create another one.
                    await new Promise((resolve) => {
                        // Create a listener to resolve the clean-up promise when the socket closes
                        this.requestSockets[socketUrl].events.on('close', () => {
                            resolve(undefined);
                        });
                        this.requestSockets[socketUrl].events.on('end', () => {
                            resolve(undefined);
                        });
                        // Close the socket.
                        this.requestSockets[socketUrl].close();
                    });
                    // Delete the socket from the list of request sockets.
                    delete this.requestSockets[socketUrl];
                    throw error;
                }
            }
            // Log that we are sending a reply.
            debug.network(`Sending request to ${address}:${port}.`);
            // Send the request.
            // NOTE: Rejections/failures here are unhandled so they propagate upstream.
            //       This can reject/fail when we cannot schedule outgoing messages:
            //       - device is offline
            //       - device is out of memory.
            //       - send timed out according to request setting.
            // NOTE: It will not reject/fail if outgoing message queue is full, instead it retry indefinitely.
            await this.requestSockets[socketUrl].send(JSON.stringify(content, jsonArraybufferReviver.replacer));
            // Declare a result variable to keep it correctly scoped.
            let result;
            try {
                // Wait for the response..
                // NOTE: This can reject/fail when we cannot receive incoming messages:
                //       - device is offline
                //       - device is out of memory
                //       - incoming message queue is full
                //       - receive timed out according to request setting.
                [result] = await this.requestSockets[socketUrl].receive();
            }
            catch (error) {
                // Extract the socket reference so that failures when closing the socket won't leave it in cache.
                // NOTE: the local copy will be deleted when we go out of scope, and actual socket will be garbage collected.
                const localCopyOfSocket = this.requestSockets[socketUrl];
                delete this.requestSockets[socketUrl];
                // Create and await a promise that cleans up the socket connection.
                // This ensures that this socket is completely cleaned up before we try to create another one.
                // NOTE: We do not use a timeout here as it might lead to us creating another socket before this one is closed.
                await new Promise((resolve) => {
                    // Create listeners for when the socket closes or ends to resolve the promise
                    localCopyOfSocket.events.on('close', () => {
                        resolve(undefined);
                    });
                    localCopyOfSocket.events.on('end', () => {
                        resolve(undefined);
                    });
                    // Teardown the connection
                    localCopyOfSocket.close();
                });
                // Define an error message.
                const errorMessage = `Failed to get a response for request sent to ${address}:${port}: ${error}`;
                // Log and then throw an error and let upstream handle the situation.
                debug.warning(errorMessage);
                throw (new Error(errorMessage));
            }
            try {
                // Parse the response.
                const parsedResponse = JSON.parse(result.toString(), jsonArraybufferReviver.reviver);
                // Return the parsed response.
                return parsedResponse;
            }
            catch (error) {
                // Log that we failed to process the response.
                debug.warning(`Failed to process response for request sent to ${address}:${port}.`);
                // Return undefined to indicate error.
                return undefined;
            }
        }
        catch (error) {
            // Re-throw the error with additional context.
            throw (new Error(`Failed to send request to ${address}:${port}: ${error}`));
        }
        finally {
            // Remove the request mutex lock.
            unlockRequest();
        }
    }
    /**
     * Replies to the current incoming request
     *
     * @param reqId   	{Buffer}	the request id that we should send the reply to (This is provided to the listenToRequests() callback).
     * @param delimiter {Buffer}	the delimiter that we should send the reply to (This is provided to the listenToRequests() callback).
     * @param data   		{any}  		the data that we should send in the reply.
     *
     * @returns {Promise<void>}
     */
    static async reply(reqId, delimiter, data) {
        // Verify than reply socket is active
        if (!this.routerSocket) {
            throw (new Error('Cannot send a reply as reply socket is not active'));
        }
        // Verify that we can send a reply, and if not..
        if (!this.routerSocket.writable) {
            // Throw an error as this breaks the assumption that we have gotten a request to reply to.
            throw (new Error('!! Throwing error since it is not possible to reply when there is no active request to reply to.'));
        }
        // Log that we are sending a reply.
        debug.network(`Sending reply to request #${this.requestPacketCounter}.`);
        debug.object(data);
        // Send the data in as a JSON encoded string.
        this.routerSocket.send([reqId, delimiter, JSON.stringify(data, jsonArraybufferReviver.replacer)]);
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
exports.OracleNetwork = OracleNetwork;
exports.OracleProtocol = OracleProtocol;
exports.OracleUnits = OracleUnits;
exports.Satoshis = Satoshis;
