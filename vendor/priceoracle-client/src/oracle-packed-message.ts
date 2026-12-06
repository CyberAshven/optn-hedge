import { z } from 'zod/v4';
import {
  binToHex,
  decodePrivateKeyWif,
  secp256k1,
  sha256,
} from '@bitauth/libauth';

import { HexSchema, PublicKeyHexSchema } from './types.js';

/**
 * Zod Schema that represents a signed message with a message, signature, and public key.
 * The message, signature, and public key must be valid hex strings.
 */
export const OracleMessageHexSchema = z.object({
  signature: HexSchema,
  message: HexSchema,
  publicKey: PublicKeyHexSchema,
});

/**
 * Represents a signed message with a message, signature, and public key.
 * The message, signature, and public key must be of the same type.
 */
export type SignedMessage<T> = {
  message: T;
  signature: T;
  publicKey: T;
};

/**
 * Base representation of an Oracle Message that does not enforce any structure.
 * The base representation validates that:
 * - The message signature is valid.
 * - The public key is 33 (compressed) or 65 (uncompressed) bytes long.
 */
export class OraclePackedMessage {
  readonly message: Uint8Array;
  readonly signature: Uint8Array;
  readonly publicKey: Uint8Array;

  constructor(message: SignedMessage<Uint8Array>) {
    // Validate that the public key is 33 (compressed) or 65 (uncompressed) bytes long.
    const isValidLength =
      message.publicKey.byteLength === 33 ||
      message.publicKey.byteLength === 65;

    if (!isValidLength) {
      throw new Error('Public key must be 33 or 65 bytes long');
    }

    // Verify that the message signature is valid.
    OraclePackedMessage.verifyMessageSignature(message);

    // Assign the message to the class properties.
    this.message = message.message;
    this.signature = message.signature;
    this.publicKey = message.publicKey;
  }

  /**
   * Convert the Oracle Message data from Uint8Arrays to a hex strings.
   *
   * @returns {SignedMessage<string>} The Packed Oracle Message data as a hex string.
   */
  toHexObject(): SignedMessage<string> {
    return {
      signature: binToHex(this.signature),
      message: binToHex(this.message),
      publicKey: binToHex(this.publicKey),
    };
  }

  /**
   * Verify if a message signature is valid for a given message.
   *
   * @param {SignedMessage<Uint8Array>} message The message to verify.
   *
   * @returns {void}
   * @throws {Error} If the message signature is invalid.
   */
  static verifyMessageSignature(message: SignedMessage<Uint8Array>): void {
    const messageHash = sha256.hash(message.message);

    const validity = secp256k1.verifySignatureSchnorr(
      message.signature,
      message.publicKey,
      messageHash,
    );

    if (!validity) {
      throw new Error('Invalid message signature');
    }
  }

  /**
   * Signs a message payload with a private key and returns the signature and public key.
   *
   * @param {Uint8Array | string} privateKeyBytesOrWIF The private key to sign the message with in either bytes or WIF format.
   * @param {Uint8Array} messageBin The message payload to sign.
   *
   * @returns {SignedMessage<Uint8Array>} The signature, public key, and message payload.
   */
  public static signMessage(
    privateKeyBytesOrWIF: Uint8Array | string,
    messageBin: Uint8Array,
  ): SignedMessage<Uint8Array> {
    // If the private key is a string, it could be a WIF encoded private key.
    // We will decode it and use the private key bytes.
    if (typeof privateKeyBytesOrWIF === 'string') {
      const decodedPrivateKey = decodePrivateKeyWif(privateKeyBytesOrWIF);

      // If we failed to decode the private key, throw an error.
      if (typeof decodedPrivateKey === 'string') {
        throw new Error('Invalid private key WIF');
      }

      // If we successfully decoded the private key, use the private key bytes.
      privateKeyBytesOrWIF = decodedPrivateKey.privateKey;
    }

    // Hash the message payload.
    const messageHash = sha256.hash(messageBin);

    // Sign the message payload.
    const signature = secp256k1.signMessageHashSchnorr(
      privateKeyBytesOrWIF,
      messageHash,
    );

    // Throw an error if we failed to sign the message.
    if (typeof signature === 'string') {
      throw new Error(`Failed to sign message: ${signature}`);
    }

    // Derive the public key from the private key.
    const publicKey = secp256k1.derivePublicKeyCompressed(privateKeyBytesOrWIF);

    // Throw an error if we failed to derive the public key.
    if (typeof publicKey === 'string') {
      throw new Error(`Failed to get public key: ${publicKey}`);
    }

    // Create a new OracleMessageData object from the message payload.
    return { signature, publicKey, message: messageBin };
  }

  /**
   * Checks if the message is a SignedMessage<string> object by validating the message, signature, and public key are all hex strings.
   *
   * @param {SignedMessage<Uint8Array | string>} message The message to check.
   *
   * @returns {boolean} True if the message is a SignedMessage<string> object, otherwise false.
   */
  static isHexMessage(
    message: SignedMessage<Uint8Array | string>,
  ): message is SignedMessage<string> {
    // Use Zod to validate that the signed message has valid hex strings.
    return OracleMessageHexSchema.safeParse(message).success;
  }

  /**
   * Checks if the message is a SignedMessage<Uint8Array> object by validating the message, signature, and public key are all Uint8Arrays.
   *
   * @param {SignedMessage<Uint8Array | string>} message The message to check.
   *
   * @returns {boolean} True if the message is a SignedMessage<Uint8Array> object, otherwise false.
   */
  static isBytesMessage(
    message: SignedMessage<Uint8Array | string>,
  ): message is SignedMessage<Uint8Array> {
    return (
      message.message instanceof Uint8Array &&
      message.signature instanceof Uint8Array &&
      message.publicKey instanceof Uint8Array
    );
  }
}
