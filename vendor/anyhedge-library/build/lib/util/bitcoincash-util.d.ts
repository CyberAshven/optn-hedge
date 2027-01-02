import type { NetworkProvider } from 'cashscript';
/**
 * Decode a private key into a hex-encoded private key.
 *
 * @param privateKeyWIF   private key WIF string to be decoded.
 *
 * @throws {Error} if the WIF string has an incorrect format.
 * @returns The decoded hex encoded private key.
 * @private
 */
export declare const decodeWIF: (privateKeyWIF: string) => string;
/**
 * Derive the compressed public key hex string corresponding to a private key (WIF or hex string)
 *
 * @param privateKeyOrWIF a BCH private key (WIF or hex string)
 *
 * @throws {Error} if the passed WIF string is invalid
 * @returns the compressed public key corresponding to the passed private key (WIF or hex string)
 * @private
 */
export declare const derivePublicKey: (privateKeyOrWIF: string) => string;
/**
 * Encode a compressed public key into a P2PKH cashaddress
 *
 * @param publicKeyHex   Compressed public key to encode into a P2PKH cashaddress
 *
 * @returns a P2PKH cashaddress corresponding to the passed compressed public key
 * @private
 */
export declare const encodeCashAddressP2PKH: (publicKeyHex: string) => string;
/**
 * Helper function to construct a P2PKH locking script hex string from a compressed public key hex string
 *
 * @param publicKeyHex   Compressed public key hex string to create a P2PKH locking script for
 *
 * @returns a P2PKH locking script hex string corresponding to the passed compressed public key hex string
 * @private
 */
export declare const buildLockScriptP2PKH: (publicKeyHex: string) => string;
/**
 * Helper function to construct a P2SH32 locking script hex string from a script bytecode hex string
 *
 * @param {string} scriptBytecodeHex   Bytecode hex string of the script for which to create a P2SH32 locking script hex string
 *
 * @returns a P2SH32 locking script hex string corresponding to the passed script bytecode hex string
 * @private
 */
export declare const buildLockScriptP2SH32: (scriptBytecodeHex: string) => string;
/**
 * Helper function to convert an address to a locking script hex string
 *
 * @param address   Address to convert to locking script hex string
 *
 * @returns a locking script hex string corresponding to the passed address
 * @private
 */
export declare const addressToLockScript: (address: string) => string;
/**
 * Helper function to convert a locking script hex to a cashaddress
 *
 * @param lockScript   lock script to be converted to cashaddress
 *
 * @returns a cashaddress corresponding to the passed lock script
 * @private
 */
export declare const lockScriptToAddress: (lockScript: string) => string;
/**
 * Broadcast a raw transaction to the BCH blockchain.
 *
 * @param transactionHex      transaction hex to be broadcasted
 * @param [networkProvider]   custom network provider to use when broadcasting
 *
 * @throws {Error} if the transaction fails to broadcast
 * @returns the transaction ID
 * @private
 */
export declare const broadcastTransaction: (transactionHex: string, networkProvider?: NetworkProvider) => Promise<string>;
//# sourceMappingURL=bitcoincash-util.d.ts.map