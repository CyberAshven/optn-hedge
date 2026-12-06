/// <reference types="node" />
import { Subscriber, Publisher, Request, Router } from 'zeromq';

/**
 * @typedef  {Object} SignedOracleMessage
 *
 * @property {Uint8Array} message    Encoded oracle message
 * @property {Uint8Array} publicKey  Oracle's public key
 * @property {Uint8Array} signature  Oracle's signature over the passed message
 */
interface SignedOracleMessage {
    message: Uint8Array;
    publicKey: Uint8Array;
    signature: Uint8Array;
}
/**
 * @typedef  {Object} OracleMessage
 *
 * @property {number}       messageTimestamp     Timestamp of when the data was recorded by the oracle.
 * @property {number}       messageSequence      Sequence number for a message in relation to all messages from the same oracle.
 * @property {number}       dataSequenceOrType   Sequence number for a data point in relation to other data messages from the same oracle if positive, or metadata type indication if negative.
 * @property {Uint8Array}   dataContent          Binary content of the oracle message.
 */
interface OracleMessage {
    messageTimestamp: number;
    messageSequence: number;
    dataSequenceOrType: number;
    dataContent: Uint8Array;
}
/**
 * @typedef  {Object} DataMessage
 *
 * @property {number}       messageTimestamp   Timestamp when data was recorded by the oracle.
 * @property {number}       messageSequence    Sequence number for a message in relation to all messages from the same oracle.
 * @property {number}       dataSequence       Sequence number for a data point in relation to other data messages from the same oracle.
 * @property {Uint8Array}   dataContent        Binary content of the data message.
 */
interface DataMessage {
    messageTimestamp: number;
    messageSequence: number;
    dataSequence: number;
    dataContent: Uint8Array;
}
/**
 * @typedef  {Object} MetadataMessage
 *
 * @property {number}   messageTimestamp     Timestamp when data was recorded by the oracle.
 * @property {number}   messageSequence      Sequence number for a message in relation to all messages from the same oracle.
 * @property {number}   metadataType         Type for the metadata value provided in the metadataString, as a negative number.
 * @property {string}   metadataContent      Information about the signing oracle, as an unicode (UTF-8) string.
 */
interface MetadataMessage {
    messageTimestamp: number;
    messageSequence: number;
    metadataType: number;
    metadataContent: string;
}
/**
 * @typedef  {Object} PriceMessage
 *
 * @property {number}   messageTimestamp   Timestamp of when data was recorded by the oracle.
 * @property {number}   messageSequence    Sequence number for a message in relation to all messages from the same oracle.
 * @property {number}   priceSequence      Sequence number for a price in relation to other price messages by the same oracle.
 * @property {number}   priceValue         Price of an asset measured in units per Bitcoin Cash.
 */
interface PriceMessage {
    messageTimestamp: number;
    messageSequence: number;
    priceSequence: number;
    priceValue: number;
}
/**
 * Tuple of a topic and message content for distribution over ZeroMQ
 * @typedef  {[ Uint8Array, Uint8Array ]} ZeroMQMessage
 */
declare type ZeroMQMessage = [Uint8Array, Uint8Array];
/**
 * Callback function for incoming packets
 */
declare type IncomingPacketCallback = (topic: string, content: any) => void;
/**
 * Callback function for incoming requests
 */
declare type IncomingRequestCallback = (reqId: Buffer, delimiter: Buffer, content: any) => void;

/**
 * Functions to manage oracle messages.
 */
declare class OracleData {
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
    static validateScriptIntegerBoundaries(name: string, value: number, byteLength: number, allowNegative?: boolean, allowPositive?: boolean, allowZero?: boolean): Promise<void>;
    /**
     * Validates that the provided number is a valid message timestamp to use in oracle messages.
     *
     * @param messageTimestamp   {number}   Timestamp when data was recorded by the oracle.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static validateMessageTimestamp(messageTimestamp: number): Promise<void>;
    /**
     * Validates that the provided number is a valid message sequence to use in oracle messages.
     *
     * @param messageSequence   {number}   Sequence number for a message in relation to all messages from the same oracle.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static validateMessageSequence(messageSequence: number): Promise<void>;
    /**
     * Validates that the provided number is a valid data sequence or metadata type to use in oracle messages.
     *
     * @param dataSequenceOrType   {number}   Sequence number for a data point in relation to other data messages from the same oracle if positive, or metadata type indication if negative.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static validateDataSequenceOrType(dataSequenceOrType: number): Promise<void>;
    /**
     * Validates that the provided number is a valid data sequence to use in oracle messages.
     *
     * @param dataSequence   {number}   Sequence number for a data point in relation to other data messages from the same oracle.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static validateDataSequence(dataSequence: number): Promise<void>;
    /**
     * Validates that the provided number is a valid metadata type to use in oracle messages.
     *
     * @param metadataType   {number}   Metadata type used to interpret the content of a metadata message.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static validateMetadataType(metadataType: number): Promise<void>;
    /**
     * Validates that the provided number is a valid message price to use in oracle messages.
     *
     * @param priceValue   {number}   Price of an asset measured in units per Bitcoin Cash.
     *
     * @returns {Promise<void>}
     * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
     */
    static validateMessagePrice(priceValue: number): Promise<void>;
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
    static validateMessageParameters(messageTimestamp: number, messageSequence: number, dataSequenceOrType: number): Promise<void>;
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
    static createOracleMessage(messageTimestamp: number, messageSequence: number, dataSequenceOrType: number, dataContentBin: Uint8Array): Promise<Uint8Array>;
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
    static createDataMessage(messageTimestamp: number, messageSequence: number, dataSequence: number, dataContentBin: Uint8Array): Promise<Uint8Array>;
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
    static createMetadataMessage(messageTimestamp: number, messageSequence: number, metadataType: number, metadataContentBin: Uint8Array): Promise<Uint8Array>;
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
    static createPriceMessage(messageTimestamp: number, messageSequence: number, priceSequence: number, priceValue: number): Promise<Uint8Array>;
    /**
    * Verifies that an oracle message has the correct structure.
    *
    * @param message          {Uint8Array}   Oracle message to verify, as an Uint8Array.
    * @param expectedLength   {number}       If set, will throw errors if the message does not match the expected length in bytes.
    *
    * @returns {Promise<void>}
    * @throws an error if the message structure is invalid.
    */
    static verifyMessageStructure(message: Uint8Array, expectedLength?: number): Promise<void>;
    /**
    * Parse a oracle message into individual parts.
    *
    * @param message   {Uint8Array}   Oracle message to parse, as an Uint8Array.
    *
    * @returns {Promise<OracleMessage>} An object with the following properties: messageTimestamp, messageSequence, dataSequenceOrType, dataContent.
    */
    static parseOracleMessage(message: Uint8Array): Promise<OracleMessage>;
    /**
    * Parse a data message into individual parts.
    *
    * @param message   {Uint8Array}   Data message to parse, as an Uint8Array.
    *
    * @returns {Promise<DataMessage>} An object with the following properties: messageTimestamp, messageSequence, dataSequence, dataContent.
    */
    static parseDataMessage(message: Uint8Array): Promise<DataMessage>;
    /**
    * Parse a metadata message into individual parts.
    *
    * @param message   {Uint8Array}   Metadata message to parse, as an Uint8Array.
    *
    * @returns {Promise<MetadataMessage>} An object with the following properties: messageTimestamp, messageSequence, metadataType, metadataContent.
    */
    static parseMetadataMessage(message: Uint8Array): Promise<MetadataMessage>;
    /**
    * Parse a PriceMessage buffer into individual parts.
    *
    * @param message   {Uint8Array}   PriceMessage to parse, as an Uint8Array.
    *
    * @returns {Promise<PriceMessage>} An object with the following properties: messageTimestamp, messageSequence, priceSequence, and priceValue.
    * @throws errors if the message structure or parsed message parts are invalid.
    */
    static parsePriceMessage(message: Uint8Array): Promise<PriceMessage>;
    /**
     * Convert a data content into a human readable number.
     *
     * @param dataContentBin   {Uint8Array}   Binary content of the data message.
     *
     * @returns {Promise<number>} the data content as a human readable number.
     */
    static getPriceValue(dataContentBin: Uint8Array): Promise<number>;
    /**
    * Convert a metadata content into a human readable string.
    *
    * @param metadataContentBin   {Uint8Array}   Binary content of the metadata message.
    *
    * @returns {Promise<string>} the metadata content as a human readable string.
    */
    static getMetadataString(metadataContentBin: Uint8Array): Promise<string>;
    /**
    * Checks if a provided oracle message is a data message.
    *
    * @param message   {Uint8Array}   Oracle message to check type of, as an Uint8Array.
    *
    * @returns {Promise<boolean>} true if the message is a data message, otherwise false.
    */
    static isDataMessage(message: Uint8Array): Promise<boolean>;
    /**
    * Checks if a provided oracle message is a metadata message.
    *
    * @param message   {Uint8Array}   Oracle message to check type of, as an Uint8Array.
    *
    * @returns {Promise<boolean>} true if the message is a metadata message, otherwise false.
    */
    static isMetadataMessage(message: Uint8Array): Promise<boolean>;
    /**
    * Sign an Oracle message.
    *
    * @param message         {Uint8Array}   Oracle message to sign.
    * @param privateKeyWIF   {string}       Private key to sign with in WIF format.
    *
    * @returns {Promise<Uint8Array>} A message signature as a Uint8Array.
    */
    static signMessage(message: Uint8Array, privateKeyWIF: string): Promise<Uint8Array>;
    /**
    * Verify if a message signature is valid for a given message.
    *
    * @param message     {Uint8Array}   Oracle message to test against, as an Uint8Array.
    * @param signature   {Uint8Array}   Message signature to verify, as an Uint8Array.
    * @param publicKey   {Uint8Array}   Public key for the signature, as an Uint8Array.
    *
    * @returns {Promise<boolean>} True if the message, signature and public key is valid, otherwise false.
    */
    static verifyMessageSignature(message: Uint8Array, signature: Uint8Array, publicKey: Uint8Array): Promise<boolean>;
    /**
     * Assembles a packet topic for use in distribution.
     *
    * @returns {Promise<Uint8Array>} the message topic as an Uint8Array.
     */
    static createPacketTopic(): Promise<Uint8Array>;
    /**
     * Assembles packet content to use in distribution.
     *
     * @param message     {Uint8Array}   Oracle message to distribute, as an Uint8Array.
     * @param publicKey   {Uint8Array}   Public key to distribute, as an Uint8Array.
     * @param signature   {Uint8Array}   Message signature to distribute, as an Uint8Array.
     *
     * @returns {Promise<Uint8Array>}
     */
    static createPacketContent(message: Uint8Array, publicKey: Uint8Array, signature: Uint8Array): Promise<Uint8Array>;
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
    static packOracleMessage(message: Uint8Array, signature: Uint8Array, publicKey: Uint8Array): Promise<ZeroMQMessage>;
    /**
    * Unpacks a signed oracle message from a distributed package.
    *
    * @param binaryPackage   {Uint8Array}   packed signed oracle message to parse, as an Uint8Array.
    *
    * @returns {Promise<SignedOracleMessage | false>} An object with the following properties: message, public key, signature, or false if unable to unpack the oracle message.
    */
    static unpackOracleMessage(binaryPackage: Uint8Array): Promise<SignedOracleMessage | false>;
}

/**
 * Oracle Network Management Class
 */
declare class OracleNetwork {
    /**
     * Counter for number of broadcast packets received.
     */
    static broadcastedPacketCounter: number;
    /**
     * List of SocketUrl to boolean to indicate whether to listen for broadcasts on a given SocketURL.
     * @private
     */
    static shouldReconnectWithBroadcast: Record<string, boolean>;
    /**
     * List of Broadcasting Sockets we are listening to (as SocketUrl to ZeroMQ Subscriber).
     * @private
     */
    static broadcastSubscriber: Record<string, Subscriber>;
    /**
     * ZeroMQ Publisher Socket for broadcasting packets.
     * @private
     */
    static broadcastPublisher: Publisher | undefined;
    /**
     * List of Relay Sockets we will relay packets to (as SocketUrl to ZeroMQ Publisher).
     * @private
     */
    static relayPublishers: Record<string, Publisher>;
    /**
     * Counter for number of relay packets received.
     */
    static relayedPacketCounter: number;
    /**
     * ZeroMQ Subscriber Socket for listening to relays.
     * @private
     */
    static relaySubscriber: Subscriber | undefined;
    /**
     * Boolean to specify whether we should continuously listen to relays.
     * @private
     */
    static shouldReconnectWithRelays: boolean;
    /**
     * Counter for number of request packets received.
     */
    static requestPacketCounter: number;
    /**
     * List of SocketUrl to ZeroMQ for listening to Requests.
     * @private
     */
    static requestSockets: Record<string, Request>;
    /**
     * Boolean to specify whether we should listen for requests.
     * @private
     */
    static shouldReconnectWithRequests: boolean;
    /**
     * Reply Socket for ZeroMQ.
     * @private
     */
    static routerSocket: Router | undefined;
    /**
     * Getter used to craft consistent socket urls.
     *
     * @param address   {string}     a hostname or IP address.
     * @param port      {number}     a port number.
     *
     * @returns {string} a socket url in the form of tcp://address:port
     */
    static getSocketUrl(address: string, port: number): string;
    /**
     * Handler for incoming packets.
     *
     * @param callback  {function}   a function that will handle incoming packets, taking topic and content as function parameters.
     * @param address   {string}     a hostname or IP address which the broadcast socket will bind to.
     * @param port      {number}     a port number which the broadcast socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static receiveBroadcastPackets(callback: IncomingPacketCallback, address: string, port: number): Promise<void>;
    /**
     * Creates a network connection and registers a callback to handle broadcasted messages.
     *
     * @param callback  {function}   a function that will handle incoming packets, taking topic and content as function parameters.
     * @param address   {string}     a hostname or IP address which the broadcast socket will bind to.
     * @param port      {number}     a port number which the broadcast socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static listenToBroadcasts(callback: IncomingPacketCallback, address: string, port?: number): Promise<void>;
    /**
     * Shuts down the network connection listening to broadcasted packages for a given address and port.
     *
     * @param address   {string}     a hostname or IP address which the broadcast socket will bind to.
     * @param port      {number}     a port number which the broadcast socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static stopListeningToBroadcasts(address: string, port?: number): Promise<void>;
    /**
     * Creates and binds a broadcast socket to the network parameters.
     *
     * @param address   {string}   a hostname or IP address which the broadcast socket will bind to.
     * @param port      {number}   a port number which the broadcast socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static setupBroadcasting(address?: string, port?: number): Promise<void>;
    /**
     * Tears down broadcasting support and release related resources.
     *
     * @param address   {string}   a hostname or IP address which the broadcast socket is bound to.
     * @param port      {number}   a port number which the broadcast socket is bound to.
     *
     * @returns {Promise<void>}
     */
    static shutdownBroadcasting(address?: string, port?: number): Promise<void>;
    /**
     * Distributes a message with a given topic to connected peers.
     *
     * @param topic     {string}   topic for the message.
     * @param content   {string}   content of the message.
     *
     * @return  {Promise<void>}
     */
    static broadcast(topic: string, content: string): Promise<void>;
    /**
     * Distributes a price message to our connected peers.
     *
     * @param message     {Uint8Array}   price message to distribute, as a Uint8Array.
     * @param signature   {Uint8Array}   message signature to verify, as a Uint8Array.
     * @param publicKey   {Uint8Array}   public key for the signature, as a Uint8Array.
     *
     * @return {Promise<void>}
     */
    static broadcastPriceMessage(message: Uint8Array, signature: Uint8Array, publicKey: Uint8Array): Promise<void>;
    /**
     * Creates and binds a relay socket to the network parameters.
     *
     * @param address   {string}   a hostname or IP address which the relay socket will bind to.
     * @param port      {number}   a port number which the relay socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static setupRelay(address: string, port?: number): Promise<void>;
    /**
     * Tears down support for relaying messages to peers.
     *
     * @param address   {string}   a hostname or IP address which the relay socket is bound to.
     * @param port      {number}   a port number which the relay socket is bound to.
     *
     * @returns {Promise<void>}
     */
    static shutdownRelay(address: string, port?: number): Promise<void>;
    /**
     * Creates a network connection and registers a callback to handle relayed messages.
     *
     * @param callback  {function}   a function that will handle incoming packets, taking topic and content as function parameters.
     * @param address   {string}     a hostname or IP address which the relay socket will bind to.
     * @param port      {number}     a port number which the relay socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static listenToRelays(callback: IncomingPacketCallback, address?: string, port?: number): Promise<void>;
    /**
     * Shuts down the network connection listening to relayed packages.
     *
     * @returns {Promise<void>}
     */
    static stopListeningToRelays(): Promise<void>;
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
    static relay(topic: string, content: string): Promise<Array<void>>;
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
    static relayPriceMessage(message: Uint8Array, signature: Uint8Array, publicKey: Uint8Array): Promise<Array<void>>;
    /**
     * Creates and initializes an incoming request socket.
     *
     * @param callback  {function}   a function that will handle incoming requests, taking content as function parameter.
     * @param address   {string}     a hostname or IP address which the request socket will bind to.
     * @param port      {number}     a port number which the request socket will bind to.
     *
     * @returns {Promise<void>}
     */
    static listenToRequests(callback: IncomingRequestCallback, address?: string, port?: number): Promise<void>;
    /**
     * Shuts down the network connection listening to request packages.
     *
     * @returns {Promise<void>}
     */
    static stopListeningToRequests(): Promise<void>;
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
    static request(content: any, address: string, port?: number, sendTimeout?: number, receiveTimeout?: number): Promise<any>;
    /**
     * Replies to the current incoming request
     *
     * @param reqId   	{Buffer}	the request id that we should send the reply to (This is provided to the listenToRequests() callback).
     * @param delimiter {Buffer}	the delimiter that we should send the reply to (This is provided to the listenToRequests() callback).
     * @param data   		{any}  		the data that we should send in the reply.
     *
     * @returns {Promise<void>}
     */
    static reply(reqId: Buffer, delimiter: Buffer, data: any): Promise<void>;
}

/**
 * Oracle Protocol Constants
 * @namespace
 */
declare const OracleProtocol: {
    /** Oracle protocol identified to use in OP_RETURN outputs. */
    IDENTIFIER: Uint8Array;
    /** Network Port to use for requests. */
    PORT_REQUEST: number;
    /** Network Port to use for broadcasts. */
    PORT_BROADCAST: number;
    /** Network Port to use for relays. */
    PORT_RELAY: number;
    /** Network Host for all interfaces (*). */
    ADDRESS_ANY: string;
    /** Network Host to use for local interface (127.0.0.1). */
    ADDRESS_LOCAL: string;
    /** The minimum message length in bytes of an oracle message, assuming the content of the message is exactly 1 byte large. */
    MINIMUM_MESSAGE_LENGTH: number;
    DEFAULT_SEND_TIMEOUT: number;
    DEFAULT_RECEIVE_TIMEOUT: number;
    METADATA_TYPES: {
        '-1': {
            name: string;
            description: string;
            format: string;
        };
        '-2': {
            name: string;
            description: string;
            format: string;
        };
        '-3': {
            name: string;
            description: string;
            format: string;
        };
        '-4': {
            name: string;
            description: string;
            format: string;
        };
        '-5': {
            name: string;
            description: string;
            format: string;
        };
        '-6': {
            name: string;
            description: string;
            format: string;
        };
        '-7': {
            name: string;
            description: string;
            format: string;
        };
        '-8': {
            name: string;
            description: string;
            format: string;
        };
        '-51': {
            name: string;
            description: string;
            format: string;
        };
        '-52': {
            name: string;
            description: string;
            format: string;
        };
        '-53': {
            name: string;
            description: string;
            format: string;
        };
        '-54': {
            name: string;
            description: string;
            format: string;
        };
        '-55': {
            name: string;
            description: string;
            format: string;
        };
        '-56': {
            name: string;
            description: string;
            format: string;
        };
        '-57': {
            name: string;
            description: string;
            format: string;
        };
    };
};

/**
 * Bitcoin Cash Units Primitive.
 *
 * Support class used to validate and convert between satoshis and BCH.
 */
declare class Satoshis {
    readonly satoshis: bigint;
    static PER_BCH: number;
    /**
     * Construct a new instance of Satoshi Units.
     *
     * @param amountInSatoshis   {number} Amount of Bitcoin Cash, in satoshis.
     * @throws {Error} if either input does not validate.
     */
    constructor(amountInSatoshis: bigint | number);
    /**
     * Instantiates from Satoshi Amount.
     *
     * @param amountInSats {bigint|number} Amount of satoshis.
     *
     * @returns {Satoshis} New instance of Satoshi Units.
     */
    static fromSats(amountInSats: bigint | number): Satoshis;
    /**
     * Instantiates from a BCH amount.
     *
     * @param amountInBch   {number} Amount of Bitcoin Cash, in BCH.
     *
     * @returns {Satoshis} New instance of Satoshi Units.
     */
    static fromBch(amountInBch: number): Satoshis;
    /**
     * Return the amount in satoshis (as a bigint).
     *
     * @returns {bigint} The amount in satoshis.
     */
    toSats(): bigint;
    /**
     * Return the amount in satoshis.
     *
     * @deprecated It is recommended to use toSats() instead.
     *
     * @returns {number} The amount in satoshis.
     */
    toSatoshis(): number;
    /**
     * Return the amount in BCH.
     *
     * @returns {number} The amount in BCH.
     */
    toBch(): number;
    /**
     * Validate an amount of satoshis.
     *
     * @param amountInSatoshis {number} Amount of satoshis.
     * @throws {Error} if the input does not validate.
     */
    static validateAmountInSatoshis(amountInSatoshis: number): void;
    /**
     * Validate an amount of BCH.
     *
     * @param amountInBch {number} Amount of BCH.
     * @throws {Error} if the input does not validate.
     */
    static validateAmountInBch(amountInBch: number): void;
}
/**
 * Oracle Units Primitive.
 *
 * When working with a price oracle, the units are not always intuitive, and it is easy to make mistakes in
 * rounding, integer requirements, and other subtle details. This class increases both convenience
 * and safety when working with values and prices related to a price oracle.
 */
declare class OracleUnits {
    readonly oracleUnits: number;
    readonly oracleUnitsPerCommonUnit: number;
    /**
     * Construct a new instance of Oracle Units.
     *
     * @param amountInOracleUnits      {number} Amount of oracle units.
     * @param oracleUnitsPerCommonUnit {number} Scaling between oracle and common units. Equivalent to "attestation scaling" in the oracle specification.
     * @throws {Error} if either input does not validate.
     */
    constructor(amountInOracleUnits: number, oracleUnitsPerCommonUnit: number);
    /**
     * Instantiates from a Common Unit Amount.
     *
     * @param commonUnits              {number} The common units amount.
     * @param oracleUnitsPerCommonUnit {number} Scaling between oracle and common units. Equivalent to "attestation scaling" in the oracle specification.
     *
     * @returns {OracleUnits} New instance of Oracle Units.
     */
    static fromCommonUnits(commonUnits: number, oracleUnitsPerCommonUnit: number): OracleUnits;
    /**
     * Instantiates from a whole (integer) satoshi amount.
     *
     * @param satoshis                 {number} The whole (integer) satoshi amount.
     * @param oracleUnitsPerCommonUnit {number} Scaling between oracle and common units. Equivalent to "attestation scaling" in the oracle specification.
     * @param priceInOracleUnitsPerBch {number} The Price (in Oracle Units per BCH) to use to convert from satoshis
     *
     * @returns {OracleUnits} New instance of Oracle Units.
     */
    static fromSatoshis(satoshis: number, oracleUnitsPerCommonUnit: number, priceInOracleUnitsPerBch: number): OracleUnits;
    /**
     * Instantiates from a BCH Amount.
     *
     * @param amountInBch                      {number} The BCH amount.
     * @param oracleUnitsPerCommonUnit {number} Scaling between oracle and common units. Equivalent to "attestation scaling" in the oracle specification.
     * @param priceInOracleUnitsPerBch {number} The Price (in Oracle Units per BCH) to use to convert from Satoshis
     *
     * @returns {OracleUnits} New instance of Oracle Units.
     */
    static fromBch(amountInBch: number, oracleUnitsPerCommonUnit: number, priceInOracleUnitsPerBch: number): OracleUnits;
    /**
     * Return the amount in Oracle Units.
     *
     * @returns {number} The amount in Oracle Units.
     */
    toOracleUnits(): number;
    /**
     * Return the amount in Common Units.
     *
     * @returns {number} The amount in Common Units.
     */
    toCommonUnits(): number;
    /**
     * Return the amount in common units, formatted as a string with configurable decimal points.
     *
     * @param roundToDigits {number | 'round_to_display'} Directive to format with general-rounding or display-rounding.
     *
     * @returns {string} The common units value as a formatted string.
     */
    toCommonUnitsFormatted(roundToDigits?: number | 'round_to_display'): string;
    /**
     * Convert the amount to whole Satoshis, calculated using a given price in Oracle Units.
     *
     * @param priceInOracleUnitsPerBch {number} The Price (in Oracle Units per BCH) to use to convert from Satoshis
     *
     * @returns {number} The amount in Satoshis.
     */
    toSatoshis(priceInOracleUnitsPerBch: number): number;
    /**
     * Convert the amount to BCH, calculated using a given price in Oracle Units.
     *
     * @param priceInOracleUnitsPerBch {number} The Price (in Oracle Units per Bch) to use to convert from Satoshis
     *
     * @returns {number} The amount in BCH.
     */
    toBch(priceInOracleUnitsPerBch: number): number;
    /**
     * Get the conventional number of decimal places that should be used when displaying the amount in Common Units.
     *
     * @returns {number} Number of decimal places that should be used when displaying in Common Units.
     */
    getDecimalPlacesForCommonUnitDisplay(): number;
    /**
     * Validate an amount of oracle units.
     *
     * @param oracleUnitsAmount {number} Amount of oracle units.
     * @throws {Error} if the input does not match price oracle specification.
     */
    static validateAmountInOracleUnits(oracleUnitsAmount: number): void;
    /**
     * Validate oracleUnitsPerCommonUnit, also known as attestation scaling according to price oracle specification.
     *
     * @param oracleUnitsPerCommonUnit {number} Scaling between oracle and common units. Equivalent to "attestation scaling" in the oracle specification.
     * @throws {Error} if the input does not match price oracle specification.
     */
    static validateOracleUnitsPerCommonUnit(oracleUnitsPerCommonUnit: number): void;
    /**
     * Validate an amount of common units.
     *
     * @param commonUnitsAmount {number} Amount of common units.
     * @throws {Error} if the input does not validate.
     */
    static validateCommonUnitsAmount(commonUnitsAmount: number): void;
    /**
     * Validate an oracle price.
     *
     * @param oracleUnitsPerBch {number} Price as oracle units per BCH.
     * @throws {Error} if the input does not match price oracle specification.
     */
    static validatePriceInOracleUnitsPerBch(oracleUnitsPerBch: number): void;
}

export { DataMessage, IncomingPacketCallback, IncomingRequestCallback, MetadataMessage, OracleData, OracleMessage, OracleNetwork, OracleProtocol, OracleUnits, PriceMessage, Satoshis, SignedOracleMessage, ZeroMQMessage };
