import { parsePriceMessageHex } from './priceMessage.js';

export interface SignedPriceMessage {
  messageHex: string;
  signatureHex: string;
  messageTimestamp: number;
  priceSequence: number;
  priceValue: number;
}

export interface SettlementWindow {
  startTimestamp: bigint;
  maturityTimestamp: bigint;
  lowLiquidationPrice: bigint;
  highLiquidationPrice: bigint;
}

export type SettlementScanResult =
  | {
      kind: 'liquidation' | 'maturation';
      settlement: SignedPriceMessage;
      previous: SignedPriceMessage;
    }
  | {
      /** Nothing settles yet; resume the next scan from this price sequence. */
      kind: 'none';
      nextCursorSequence: number;
    };

export function toSignedPriceMessage(
  messageHex: string,
  signatureHex: string,
): SignedPriceMessage {
  const parsed = parsePriceMessageHex(messageHex);
  return {
    messageHex: messageHex.toLowerCase(),
    signatureHex: signatureHex.toLowerCase(),
    messageTimestamp: parsed.messageTimestamp,
    priceSequence: parsed.priceSequence,
    priceValue: parsed.priceValue,
  };
}

/**
 * Walks price messages in price-sequence order, starting at `cursorSequence`,
 * and returns the first message the AnyHedge v0.12 `payout` path accepts:
 *
 * - every settlement message needs the message with priceSequence − 1 as its
 *   `previousMessage`, and that previous message must be before maturity;
 * - liquidation: start <= timestamp < maturity and price <= low or >= high;
 * - maturation: the first message with timestamp >= maturity.
 *
 * The scan stops at the first gap in the sequence, so a missing relay message
 * never causes a later (invalid) message to be used.
 */
export function scanForSettlement(
  window: SettlementWindow,
  messages: ReadonlyArray<SignedPriceMessage>,
  cursorSequence: number,
): SettlementScanResult {
  const bySequence = new Map<number, SignedPriceMessage>();
  for (const message of messages) {
    bySequence.set(message.priceSequence, message);
  }

  let previous = bySequence.get(cursorSequence);
  if (!previous) {
    return { kind: 'none', nextCursorSequence: cursorSequence };
  }

  for (let sequence = cursorSequence + 1; ; sequence += 1) {
    const current = bySequence.get(sequence);
    if (!current) {
      return { kind: 'none', nextCursorSequence: previous.priceSequence };
    }

    const timestamp = BigInt(current.messageTimestamp);
    const price = BigInt(current.priceValue);
    const previousBeforeMaturity =
      BigInt(previous.messageTimestamp) < window.maturityTimestamp;

    if (previousBeforeMaturity && timestamp >= window.startTimestamp) {
      if (timestamp >= window.maturityTimestamp) {
        return { kind: 'maturation', settlement: current, previous };
      }
      if (
        price <= window.lowLiquidationPrice ||
        price >= window.highLiquidationPrice
      ) {
        return { kind: 'liquidation', settlement: current, previous };
      }
    }

    previous = current;
  }
}
