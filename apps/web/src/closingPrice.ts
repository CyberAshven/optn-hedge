import type { OracleWithTick } from './api';
import type { Core } from './core/core';
import type { MatchedContract, PriceGuardStatusDto } from './types';

/** An older price of the oracle is one the core does not sign any more. */
const SILENT_AFTER_MS = 600_000;
/** The page reads the price every 30 seconds and signs none that it asked for longer ago than this. */
const SHOWN_FOR_MS = 90_000;

export const CHAINLINK_FEED = 'https://data.chain.link/feeds/bsc/mainnet/bch-usd';

interface Price {
  /** What the oracle or Chainlink says. */
  said: string;
  /** What to sign: the same, or the limit of the contract when that lies beyond it. */
  text: string;
  /** That in the units of the oracle, as the contract counts. */
  value: number;
}

/** What says at which price a contract can be closed. */
export type ClosingTerms = Pick<
  MatchedContract,
  'oraclePublicKey' | 'unitCode' | 'lowLiquidationPrice' | 'highLiquidationPrice'
>;

/** Whose price an early close can go by now. */
export type ClosingPrice =
  | (Price & { by: 'oracle' })
  | (Price & { by: 'chainlink'; atMs: number; silentSinceMs: number | null })
  | { by: 'nobody'; silentSinceMs: number | null };

/** A price with all digits that the oracle signs. Its scaling is a power of ten. */
export const priceText = (value: number, attestationScaling: number): string =>
  (value / attestationScaling).toFixed(String(attestationScaling).length - 1);

/**
 * The oracle's newest price, which the core checks. When the oracle is silent it is Chainlink's, as the server read it.
 * What silence is goes by the clock of the server: with a wrong one here the core says so.
 */
export function closingPrice(
  core: Core,
  { oraclePublicKey, unitCode, lowLiquidationPrice, highLiquidationPrice }: ClosingTerms,
  oracles: OracleWithTick[],
  server: { nowMs: number; priceGuard?: PriceGuardStatusDto },
  now: number,
): ClosingPrice {
  const oracle = oracles.find(({ publicKey }) => publicKey === oraclePublicKey);
  if (!oracle) return { by: 'nobody', silentSinceMs: null };
  const { attestationScaling, latestTick: tick } = oracle;
  const price = (said: number): Price => {
    // Beyond its limits a contract pays the same as at the limit, and the core signs no other price.
    const value = Math.min(Math.max(said, Number(lowLiquidationPrice)), Number(highLiquidationPrice));
    return { said: priceText(said, attestationScaling), text: priceText(value, attestationScaling), value };
  };
  const silentSinceMs = tick && tick.messageTimestamp * 1000;
  const isSilent = silentSinceMs === null || server.nowMs - silentSinceMs > SILENT_AFTER_MS;
  if (tick && !isSilent) {
    return { by: 'oracle', ...price(core('signedPrice', { oraclePublicKey, tick, now })) };
  }
  const { referencePriceUsd = null, referenceUpdatedAtMs: atMs = null } = server.priceGuard ?? {};
  // Chainlink has a price in dollars only.
  if (unitCode !== 'USD' || referencePriceUsd === null || atMs === null) return { by: 'nobody', silentSinceMs };
  return { by: 'chainlink', ...price(Math.round(referencePriceUsd * attestationScaling)), atMs, silentSinceMs };
}

/** Refuses a price that has been on the page for too long, for example while this computer slept. */
export function checkShownPrice(askedAtMs: number, nowMs: number): void {
  if (Math.abs(nowMs - askedAtMs) <= SHOWN_FOR_MS) return;
  throw new Error('This price was read too long ago. Try again when the page shows the next one.');
}
