import {
  base64ToBin,
  bigIntToCompactUint,
  binToHex,
  flattenBinArray,
  hash256,
  hexToBin,
  isBase64,
  secp256k1,
  utf8ToBin,
} from '@bitauth/libauth';

const SIGNED_MESSAGE_PREFIX = utf8ToBin('\x18Bitcoin Signed Message:\n');

/** Hash used by Electron Cash, mainnet-js and WalletConnect `bch_signMessage`. */
export function signedMessageHash(message: string): Uint8Array {
  const body = utf8ToBin(message);
  return hash256(
    flattenBinArray([SIGNED_MESSAGE_PREFIX, bigIntToCompactUint(BigInt(body.length)), body]),
  );
}

/**
 * Recovers the compressed public key from a base64 65-byte recoverable
 * signature (header 27–34). Returns null when the signature is malformed.
 */
export function recoverSignedMessagePublicKey(
  message: string,
  signatureBase64: string,
): string | null {
  if (!isBase64(signatureBase64)) return null;
  const signature = base64ToBin(signatureBase64);
  if (signature.length !== 65) return null;
  const header = signature[0];
  if (header < 27 || header > 34) return null;
  const recoveryId = ((header - 27) & 3) as 0 | 1 | 2 | 3;
  const recovered = secp256k1.recoverPublicKeyCompressed(
    signature.slice(1),
    recoveryId,
    signedMessageHash(message),
  );
  return typeof recovered === 'string' ? null : binToHex(recovered);
}

/**
 * Verifies a signature by `publicKeyHex` over a 32-byte digest. Accepted:
 * - hex 64-byte BCH Schnorr or DER low-S ECDSA over the digest (bots, SDKs);
 * - base64 Bitcoin Signed Message over the digest's lowercase hex text
 *   (what wallets produce through WalletConnect `bch_signMessage`).
 */
export function verifyDigestSignature(
  digest: Uint8Array,
  publicKeyHex: string,
  signature: string,
): boolean {
  const clean = signature.trim();
  const publicKey = publicKeyHex.trim().toLowerCase();
  if (!/^(02|03)[0-9a-f]{64}$/.test(publicKey)) return false;

  if (/^[0-9a-fA-F]+$/.test(clean) && clean.length % 2 === 0) {
    const sig = hexToBin(clean);
    const pub = hexToBin(publicKey);
    if (sig.length === 64) return secp256k1.verifySignatureSchnorr(sig, pub, digest);
    if (sig.length >= 8 && sig.length <= 72) {
      return secp256k1.verifySignatureDERLowS(sig, pub, digest);
    }
    return false;
  }

  return recoverSignedMessagePublicKey(binToHex(digest), clean) === publicKey;
}
