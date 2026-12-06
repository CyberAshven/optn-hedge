import { binToNumberInt32LE } from '@bitauth/libauth';
import {
  OraclePackedMessage,
  type SignedMessage,
} from './oracle-packed-message.js';

import { OracleProtocol } from './protocol.js';

/**
 * Base class for Oracle messages that meet the following criteria:
 * - Have a message timestamp that is a 4 byte integer (bytes 1 - 4).
 * - Have a message sequence that is a 4 byte integer (bytes 5 - 8).
 * - Have a data sequence or metadata type that is a 4 byte integer (bytes 9 - 12).
 * - Have a data content that is a variable length byte array (bytes 13 - end).
 */
export class OracleDataMessage extends OraclePackedMessage {
  constructor(message: SignedMessage<Uint8Array>) {
    // Verify that the message structure is valid.
    OracleDataMessage.verifyMessageStructure(message);

    // Validate that message parts are in valid formats.
    OracleDataMessage.validateMessageTimestamp(message);
    OracleDataMessage.validateMessageSequence(message);
    OracleDataMessage.validateDataSequenceOrType(message);

    // Call the super constructor, verifies the message signature and that the public key is a correct length.
    super(message);
  }

  get messageTimestamp(): number {
    return binToNumberInt32LE(this.message.slice(0, 4));
  }

  get messageSequence(): number {
    return binToNumberInt32LE(this.message.slice(4, 8));
  }

  get dataSequenceOrType(): number {
    return binToNumberInt32LE(this.message.slice(8, 12));
  }

  get dataContent(): Uint8Array {
    return this.message.slice(12);
  }

  /**
   * Verifies that an oracle message has the correct structure.
   *
   * @param {SignedMessage<Uint8Array>} message The message to verify.
   * @param {number} expectedLength If set, will throw errors if the message does not match the expected length in bytes.
   *
   * @returns {void}
   * @throws an error if the message structure is invalid.
   */
  static verifyMessageStructure(
    message: SignedMessage<Uint8Array>,
    expectedLength: number = 0,
  ): void {
    // Throw an error if the provided message is too short.
    if (message.message.byteLength < OracleProtocol.MINIMUM_MESSAGE_LENGTH) {
      throw new Error(
        `Failed to parse oracle message, provided message size (${message.message.byteLength} bytes) is less than the minimum ${OracleProtocol.MINIMUM_MESSAGE_LENGTH}.`,
      );
    }

    // Throw an error if the provided message length does not match the expected message length.
    if (expectedLength && message.message.byteLength !== expectedLength) {
      throw new Error(
        `Failed to parse oracle message, provided message size (${message.message.byteLength} bytes) does not match the expected size of ${expectedLength} bytes.`,
      );
    }
  }

  /**
   * Validates that the provided value is an integer number that is safe to use in script.
   *
   * @param {string} name Name of the value to use in error messages.
   * @param {number} value Value to validate boundaries for.
   * @param {number} byteLength Number of bytes the number will use.
   * @param {boolean} allowNegative If false, throws an error if the value is negative.
   * @param {boolean} allowPositive If false, throws an error if the value is positive.
   * @param {boolean} allowZero If false, throws an error if the value is zero.
   *
   * @returns {void}
   * @throws {Error} an error if the provided value is something other than a valid, integer number in the acceptable range.
   */
  static validateScriptIntegerBoundaries(
    name: string,
    value: number,
    byteLength: number,
    allowNegative: boolean = false,
    allowPositive: boolean = true,
    allowZero: boolean = false,
  ): void {
    // Throw an error if the provided value is not a number.
    if (typeof value !== 'number') {
      throw new Error(
        `Expected ${name} to be a number, but got ${typeof value}.`,
      );
    }

    // Throw an error if the provided value is not an integer.
    if (value !== Math.floor(value)) {
      throw new Error(`Expected ${name} to be an integer, but got ${value}.`);
    }

    // Calculate the largest possible script value given the byteLength.
    const availableBits = byteLength * 8 - 1;
    const maxScriptValue = 2 ** availableBits - 1;

    // Throw an error if the provided value is outside of the signed script data structure.
    if (value >= maxScriptValue) {
      throw new Error(
        `Expected ${name} to be a number less than ${maxScriptValue}, but got ${value}.`,
      );
    }

    // Throw an error if we should reject zero, and the provided value is exactly zero.
    if (!allowZero && value === 0) {
      throw new Error(`Expected ${name} to be non-zero, but got ${value}.`);
    }

    // Throw an error if we should reject negative values, and the provided value is negative.
    if (!allowNegative && value < 0) {
      throw new Error(`Expected ${name} to be non-negative, but got ${value}.`);
    }

    // Throw an error if we should reject positive values, and the provided value is positive.
    if (!allowPositive && value > 0) {
      throw new Error(`Expected ${name} to be non-positive, but got ${value}.`);
    }
  }

  /**
   * Validates that the provided number is a valid data sequence or metadata type to use in oracle messages.
   *
   * @param {SignedMessage<Uint8Array>} message The message to validate.
   *
   * @returns {void}
   * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
   */
  static validateDataSequenceOrType(message: SignedMessage<Uint8Array>): void {
    // Get the data sequence or metadata type from the message.
    const dataSequenceOrType = binToNumberInt32LE(message.message.slice(8, 12));

    // Data sequence and metadata types are both 4 bytes long.
    const byteLength = 4;

    // Declared a named parameter for legibility.
    const allowNegativeNumbers = true;

    // Validate that the provided value is within bounds.
    this.validateScriptIntegerBoundaries(
      'dataSequenceOrType',
      dataSequenceOrType,
      byteLength,
      allowNegativeNumbers,
    );
  }

  /**
   * Validates that the provided number is a valid message timestamp to use in oracle messages.
   *
   * @param {SignedMessage<Uint8Array>} message The message to validate.
   *
   * @returns {void}
   * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
   */
  static validateMessageTimestamp(message: SignedMessage<Uint8Array>): void {
    // Get the message timestamp from the message.
    const messageTimestamp = binToNumberInt32LE(message.message.slice(0, 4));

    // Message timestamps are 4 bytes long.
    // NOTE: this restriction will cause problems in 2038, see https://en.wikipedia.org/wiki/Year_2038_problem
    const byteLength = 4;

    // Validate that the provided value is within bounds.
    this.validateScriptIntegerBoundaries(
      'messageTimestamp',
      messageTimestamp,
      byteLength,
    );
  }

  /**
   * Validates that the provided number is a valid message sequence to use in oracle messages.
   *
   * @param {SignedMessage<Uint8Array>} message The message to validate.
   *
   * @returns {void}
   * @throws {Error} an error if the provided number is something other than a valid, integer number in the acceptable range.
   */
  static validateMessageSequence(message: SignedMessage<Uint8Array>): void {
    // Get the message sequence from the message.
    const messageSequence = binToNumberInt32LE(message.message.slice(4, 8));

    // Message sequences are 4 bytes long.
    const byteLength = 4;

    // Validate that the provided value is within bounds.
    this.validateScriptIntegerBoundaries(
      'messageSequence',
      messageSequence,
      byteLength,
    );
  }
}
