import {
  binToNumberInt32LE,
  flattenBinArray,
  numberToBinInt32LE,
  hexToBin,
} from '@bitauth/libauth';
import {
  OracleMessageHexSchema,
  type SignedMessage,
} from './oracle-packed-message.js';
import { OracleDataMessage } from './oracle-data-message.js';

// Price messages are 16 bytes.
const PRICE_MESSAGE_LENGTH = 16;

/**
 * Required data for a new price message to be created.
 */
export type PriceMessageData = {
  messageTimestamp: number;
  messageSequence: number;
  priceSequence: number;
  priceValue: number;
};

/**
 * Specialization of OracleDataMessage that has a price.
 * It enforces that the message is a price message by validating:
 * - The dataSequenceOrType is above 0 (> 0)
 * - Total message length is 16 bytes
 */
export class OraclePriceMessage extends OracleDataMessage {
  /**
   * Create a new OraclePriceMessage from a message payload.
   *
   * @param {SignedMessage<Uint8Array | string>} signedMessage The message payload to create the OraclePriceMessage from.
   *
   * @returns {OraclePriceMessage} The OraclePriceMessage object.
   */
  static from(
    signedMessage: SignedMessage<Uint8Array | string>,
  ): OraclePriceMessage {
    if (OracleDataMessage.isHexMessage(signedMessage)) {
      return OraclePriceMessage.fromHexObject(signedMessage);
    }

    if (OracleDataMessage.isBytesMessage(signedMessage)) {
      return OraclePriceMessage.fromBytesObject(signedMessage);
    }

    throw new Error('Invalid message encoding');
  }

  /**
   * Create a new OraclePriceMessage from a hex-encoded message payload.
   *
   * @param {SignedMessage<string>} signedMessage The message payload to create the OraclePriceMessage from.
   *
   * @returns {OraclePriceMessage} The OraclePriceMessage object.
   */
  static fromHexObject(
    signedMessage: SignedMessage<string>,
  ): OraclePriceMessage {
    // Make sure our hex strings are valid.
    OracleMessageHexSchema.parse(signedMessage);

    // Convert the hex strings to Uint8Arrays
    return OraclePriceMessage.from({
      signature: hexToBin(signedMessage.signature),
      message: hexToBin(signedMessage.message),
      publicKey: hexToBin(signedMessage.publicKey),
    });
  }

  /**
   * Create a new OraclePriceMessage from a bytes-encoded message payload.
   *
   * @param {SignedMessage<Uint8Array>} signedMessage The message payload to create the OraclePriceMessage from.
   *
   * @returns {OraclePriceMessage} The OraclePriceMessage object.
   */
  static fromBytesObject(
    signedMessage: SignedMessage<Uint8Array>,
  ): OraclePriceMessage {
    return new OraclePriceMessage(signedMessage);
  }

  /**
   * Creates a new OraclePriceMessage object.
   *
   * @param {Uint8Array | string} privateKeyBytesOrWIF The private key to sign the message with in either bytes or WIF format.
   * @param {PriceMessageData} priceMessageData The price message data to create the OraclePriceMessage from.
   *
   * @returns {OraclePriceMessage} The OraclePriceMessage object.
   */
  static create(
    privateKeyBytesOrWIF: Uint8Array | string,
    priceMessageData: PriceMessageData,
  ): OraclePriceMessage {
    // Convert the message timestamp, message sequence, data sequence, and price value to binary.
    const messageTimestamp = numberToBinInt32LE(
      priceMessageData.messageTimestamp,
    );
    const messageSequence = numberToBinInt32LE(
      priceMessageData.messageSequence,
    );
    const priceSequence = numberToBinInt32LE(priceMessageData.priceSequence);
    const priceValue = numberToBinInt32LE(priceMessageData.priceValue);

    // Concatenate the message timestamp, message sequence, data sequence, and price value.
    const messageBin = flattenBinArray([
      messageTimestamp,
      messageSequence,
      priceSequence,
      priceValue,
    ]);

    // Create a new OracleMessage object from the message payload.
    const messageData = OracleDataMessage.signMessage(
      privateKeyBytesOrWIF,
      messageBin,
    );

    // Create a new OraclePriceMessage instance from the message payload.
    return OraclePriceMessage.from(messageData);
  }

  constructor(message: SignedMessage<Uint8Array>) {
    // Validate that the message is a price message.
    if (!OraclePriceMessage.isPriceMessage(message.message)) {
      throw new Error('Invalid price message');
    }

    // Verify that the provided price message has a valid structure.
    OracleDataMessage.verifyMessageStructure(message, PRICE_MESSAGE_LENGTH);

    // Validate that the data sequence is valid.
    OraclePriceMessage.validateDataSequence(message);

    // Validate that the price itself has a valid format.
    OraclePriceMessage.validateMessagePrice(message);

    super(message);
  }

  get priceSequence(): number {
    return this.dataSequenceOrType;
  }

  get priceValue(): number {
    // Get the data content of the message.
    const dataContentBin = this.message.slice(12, 16);

    // Parse the message price from the content of the message.
    const decodedPriceValue = binToNumberInt32LE(dataContentBin);

    return decodedPriceValue;
  }

  /**
   * Validates that the provided number is a valid message price to use in oracle messages.
   *
   * @param {SignedMessage<Uint8Array>} message The message to validate.
   *
   * @returns {void}
   * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
   */
  static validateMessagePrice(message: SignedMessage<Uint8Array>): void {
    // Get the price value from the message.
    const priceValue = binToNumberInt32LE(message.message.slice(12, 16));

    // Message prices are 4 bytes long.
    const byteLength = 4;

    // Validate that the provided value is within bounds.
    OracleDataMessage.validateScriptIntegerBoundaries(
      'priceValue',
      priceValue,
      byteLength,
    );
  }

  /**
   * Validates that the provided number is a valid data sequence to use in oracle messages.
   *
   * @param {SignedMessage<Uint8Array>} message The message to validate.
   *
   * @returns {void}
   * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
   */
  static validateDataSequence(message: SignedMessage<Uint8Array>): void {
    // Get the data sequence from the message.
    const dataSequence = binToNumberInt32LE(message.message.slice(8, 12));

    // Data sequences are 4 byte long.
    const byteLength = 4;

    // Validate that the provided value is within bounds.
    OracleDataMessage.validateScriptIntegerBoundaries(
      'dataSequence',
      dataSequence,
      byteLength,
    );
  }

  /**
   * Validates that the provided message is a price message.
   *
   * @param {Uint8Array} message The message to validate.
   *
   * @returns {boolean} True if the message is a price message, otherwise false.
   */
  static isPriceMessage(message: Uint8Array): boolean {
    // Get the data sequence or type from the message.
    const dataSequenceOrType = binToNumberInt32LE(message.slice(8, 12));

    // If the data sequence or type is greater than 0, then the message is a price message.
    if (dataSequenceOrType > 0) {
      return true;
    }

    // Otherwise, the message is not a price message.
    return false;
  }
}
