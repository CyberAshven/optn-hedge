import {
  numberToBinInt32LE,
  flattenBinArray,
  binToNumberInt32LE,
  hexToBin,
} from '@bitauth/libauth';
import {
  OracleMessageHexSchema,
  type SignedMessage,
} from './oracle-packed-message.js';
import { OracleDataMessage } from './oracle-data-message.js';

import { MetadataType, OracleProtocol } from './protocol.js';

/**
 * Required data for a new metadata message to be created.
 */
export type MetadataMessageData = {
  messageTimestamp: number;
  messageSequence: number;
  metadataType: number;
  metadataContent: string;
};

/**
 * Specialization of OracleDataMessage class that has metadata type and content.
 * It enforces that the message is a metadata message by validating:
 * - The dataSequenceOrType is below 0 (< 0)
 */
export class OracleMetadataMessage extends OracleDataMessage {
  /**
   * Create a new OracleMetadataMessage from a signed message payload.
   *
   * Note: Accepts messages as either hex or bytes.
   *
   * @param {SignedMessage<Uint8Array | string>} signedMessage The message payload to create the OracleMetadataMessage from.
   *
   * @returns {OracleMetadataMessage}
   */
  static from(
    signedMessage: SignedMessage<Uint8Array | string>,
  ): OracleMetadataMessage {
    if (OracleDataMessage.isHexMessage(signedMessage)) {
      return OracleMetadataMessage.fromHexObject(signedMessage);
    }

    if (OracleDataMessage.isBytesMessage(signedMessage)) {
      return OracleMetadataMessage.fromBytesObject(signedMessage);
    }

    throw new Error('Invalid message encoding');
  }

  /**
   * Create a new OracleMetadataMessage from a hex-encoded signed message payload.
   *
   * @param {SignedMessage<string>} signedMessage The message payload to create the OracleMetadataMessage from.
   *
   * @returns {OracleMetadataMessage}
   */
  static fromHexObject(
    signedMessage: SignedMessage<string>,
  ): OracleMetadataMessage {
    // Make sure our hex strings are valid.
    OracleMessageHexSchema.parse(signedMessage);

    // Convert the hex strings to Uint8Arrays
    return OracleMetadataMessage.from({
      signature: hexToBin(signedMessage.signature),
      message: hexToBin(signedMessage.message),
      publicKey: hexToBin(signedMessage.publicKey),
    });
  }

  /**
   * Create a new OracleMetadataMessage from a bytes-encoded signed message.
   *
   * @param {SignedMessage<Uint8Array>} signedMessage The message payload to create the OracleMetadataMessage from.
   *
   * @returns {OracleMetadataMessage}
   */
  static fromBytesObject(
    signedMessage: SignedMessage<Uint8Array>,
  ): OracleMetadataMessage {
    return new OracleMetadataMessage(signedMessage);
  }

  /**
   * Creates a new OracleMetadataMessage object.
   *
   * @param {Uint8Array | string} privateKeyBytesOrWIF The private key to sign the message with in either bytes or WIF format.
   * @param {MetadataMessageData} metadataMessageData The metadata message data to create the OracleMetadataMessage from.
   *
   * @returns {OracleMetadataMessage} The OracleMetadataMessage object.
   */
  static create(
    privateKeyBytesOrWIF: Uint8Array | string,
    metadataMessageData: MetadataMessageData,
  ): OracleMetadataMessage {
    // Convert the message timestamp, message sequence, metadata type, and metadata content to binary.
    const messageTimestamp = numberToBinInt32LE(
      metadataMessageData.messageTimestamp,
    );
    const messageSequence = numberToBinInt32LE(
      metadataMessageData.messageSequence,
    );
    const metadataType = numberToBinInt32LE(metadataMessageData.metadataType);
    const metadataContent = new TextEncoder().encode(
      metadataMessageData.metadataContent,
    );

    // Concatenate the message timestamp, message sequence, metadata type, and metadata content.
    const messageBin = flattenBinArray([
      messageTimestamp,
      messageSequence,
      metadataType,
      metadataContent,
    ]);

    // Create a new OracleMessage object from the message payload.
    const messageData = OracleDataMessage.signMessage(
      privateKeyBytesOrWIF,
      messageBin,
    );

    // Create a new OracleMetadataMessage instance from the message payload.
    return OracleMetadataMessage.from(messageData);
  }

  constructor(message: SignedMessage<Uint8Array>) {
    super(message);

    // Validate that the message is a metadata message.
    if (!OracleMetadataMessage.isMetadataMessage(message.message)) {
      throw new Error('Invalid metadata message');
    }

    // Validate that the metadata type is valid.
    OracleMetadataMessage.validateMetadataType(message);
  }

  get metadataType(): number {
    return this.dataSequenceOrType;
  }

  get metadataContent(): string {
    // transform uint8Array to string
    const decodedString = new TextDecoder().decode(this.dataContent);

    // Return the decoded string.
    return decodedString;
  }

  get metadataTypeInfo(): MetadataType | null {
    // Get the metadata type
    const metadataType = this.dataSequenceOrType.toString();

    // Get the field name
    const field =
      OracleProtocol.METADATA_TYPES[
        metadataType as keyof typeof OracleProtocol.METADATA_TYPES
      ];

    // Return null if the field is not found
    if (!field) {
      return null;
    }

    return field;
  }

  /**
   * Validates that the provided number is a valid metadata type to use in oracle messages.
   *
   * @param {SignedMessage<Uint8Array>} message The message to validate.
   *
   * @returns {void}
   * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
   */
  static validateMetadataType(message: SignedMessage<Uint8Array>): void {
    // Get the metadata type from the message.
    const metadataType = binToNumberInt32LE(message.message.slice(8, 12));

    // Metadata types 4 bytes lonsg.
    const byteLength = 4;

    // Declared named parameters for legibility.
    const allowNegativeNumbers = true;
    const allowPositiveNumbers = false;

    // Validate that the provided value is within bounds.
    OracleDataMessage.validateScriptIntegerBoundaries(
      'metadataType',
      metadataType,
      byteLength,
      allowNegativeNumbers,
      allowPositiveNumbers,
    );
  }

  /**
   * Validates that the provided message is a metadata message.
   *
   * @param {Uint8Array} message The message to validate.
   *
   * @returns {boolean} True if the message is a metadata message, otherwise false.
   */
  static isMetadataMessage(message: Uint8Array): boolean {
    const dataSequenceOrType = binToNumberInt32LE(message.slice(8, 12));

    if (dataSequenceOrType < 0) {
      return true;
    }

    return false;
  }
}
