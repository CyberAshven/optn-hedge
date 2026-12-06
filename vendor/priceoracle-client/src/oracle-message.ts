import { OraclePriceMessage } from './oracle-price-message.js';
import { OracleMetadataMessage } from './oracle-metadata-message.js';
import { type SignedMessage } from './oracle-packed-message.js';
import { hexToBin } from '@bitauth/libauth';

/**
 * OracleMessage is the main entry-point for creating OraclePriceMessage or OracleMetadataMessage objects.
 */
export class OracleMessage {
  /**
   * Creates a OraclePriceMessage or OracleMetadataMessage from a message data object.
   *
   * Note: Accepts messages as either hex or bytes.
   *
   * @param {SignedMessage<Uint8Array | string>} signedMessage The message data object to create the OraclePriceMessage or OracleMetadataMessage from.
   *
   * @returns {OraclePriceMessage | OracleMetadataMessage} The OraclePriceMessage or OracleMetadataMessage object.
   */
  static from(
    signedMessage: SignedMessage<Uint8Array | string>,
  ): OraclePriceMessage | OracleMetadataMessage {
    // Convert the message to a Uint8Array if it is a hex string so we can use it to determine the message type.
    const messageContents =
      signedMessage.message instanceof Uint8Array
        ? signedMessage.message
        : hexToBin(signedMessage.message);

    // Check if the message is a metadata message.
    if (OracleMetadataMessage.isMetadataMessage(messageContents)) {
      return OracleMetadataMessage.from(signedMessage);
    }

    // Check if the message is a price message.
    if (OraclePriceMessage.isPriceMessage(messageContents)) {
      return OraclePriceMessage.from(signedMessage);
    }

    // If the message is not a metadata or price message, throw an error.
    throw new Error('Invalid message type');
  }

  /**
   * Checks the message's Data Sequence or Type to determine if it is a metadata message.
   *
   * @param {OraclePriceMessage | OracleMetadataMessage} message The message to check.
   *
   * @returns {boolean} True if the message is a metadata message, otherwise false.
   */
  static isMetadataMessage(
    message: OraclePriceMessage | OracleMetadataMessage,
  ): message is OracleMetadataMessage {
    return OracleMetadataMessage.isMetadataMessage(message.message);
  }

  /**
   * Checks the message's Data Sequence or Type to determine if it is a price message.
   *
   * @param {OraclePriceMessage | OracleMetadataMessage} message The message to check.
   *
   * @returns {boolean} True if the message is a price message, otherwise false.
   */
  static isPriceMessage(
    message: OraclePriceMessage | OracleMetadataMessage,
  ): message is OraclePriceMessage {
    return OraclePriceMessage.isPriceMessage(message.message);
  }
}
