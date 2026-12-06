import { binToHex, hexToBin, secp256k1 } from '@bitauth/libauth';
import { OracleData } from '@generalprotocols/price-oracle';
import { describe, expect, it } from 'vitest';
import { parsePriceMessageHex } from '../services/oracleService.js';

describe('oracleParser', () => {
  it('decodes PriceOracle 16-byte binary message signed with Schnorr', async () => {
    const privKey = hexToBin(
      '0000000000000000000000000000000000000000000000000000000000000001',
    );
    const pubKey = secp256k1.derivePublicKeyCompressed(privKey);
    if (typeof pubKey === 'string') throw new Error(pubKey);

    const msgBin = await OracleData.createPriceMessage(
      1760000000,
      42,
      41,
      45_123, // $451.23 at scaling 100
    );
    const msgHex = binToHex(msgBin);
    const parsed = parsePriceMessageHex(msgHex);

    expect(parsed.messageTimestamp).toBe(1760000000);
    expect(parsed.messageSequence).toBe(42);
    expect(parsed.priceSequence).toBe(41);
    expect(parsed.priceValue).toBe(45_123);
  });

  it('rejects metadata (negative sequence) messages as price ticks', async () => {
    // messageType = -1 in bytes 8..11
    const hex = '0000006401000000ffffffff4f50544e';
    expect(() => parsePriceMessageHex(hex)).toThrow();
  });
});
