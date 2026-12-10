export interface ParsedPriceMessage {
  messageTimestamp: number;
  messageSequence: number;
  priceSequence: number;
  priceValue: number;
}

/**
 * Decode a 16-byte PriceOracle binary price message according to the
 * PriceOracle Specification:
 *   0..3   uint32 LE  messageTimestamp
 *   4..7   uint32 LE  messageSequence
 *   8..11  int32  LE  priceSequence (> 0 for price messages)
 *   12..15 int32  LE  priceValue
 */
export function parsePriceMessageHex(hex: string): ParsedPriceMessage {
  const clean = hex.trim();
  if (!/^[0-9a-fA-F]{32}$/.test(clean)) {
    throw new Error(`Invalid 16-byte PriceOracle message hex: ${hex}`);
  }
  const buf = Buffer.from(clean, 'hex');
  const messageTimestamp = buf.readUInt32LE(0);
  const messageSequence = buf.readUInt32LE(4);
  const priceSequence = buf.readInt32LE(8);
  const priceValue = buf.readInt32LE(12);
  if (priceSequence <= 0) {
    throw new Error(
      `Expected positive priceSequence in price message, got ${priceSequence}`,
    );
  }
  if (priceValue <= 0) {
    throw new Error(`Expected positive priceValue, got ${priceValue}`);
  }
  return { messageTimestamp, messageSequence, priceSequence, priceValue };
}
