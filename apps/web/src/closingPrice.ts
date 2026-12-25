import type { OracleWithTick } from './api';
import type { Core } from './core/core';
import type { MatchedContract, PriceGuardStatusDto } from './types';

/** An older price of the oracle is one the core does not sign any more. */
const SILENT_AFTER_SECONDS = 600;

export const CHAINLINK_FEED = 'https://data.chain.link/feeds/bsc/mainnet/bch-usd';

interface Price {
  /** In the units of the oracle, as the contract counts. */
  value: number;
  human: number;
}

/** Whose price an early close can go by now. */
export type ClosingPrice =
  | (Price & { by: 'oracle' })
  | (Price & { by: 'chainlink'; atMs: number; silentSinceMs: number | null })
  | { by: 'nobody'; silentSinceMs: number | null };

/** The oracle's newest price, which the core checks. When the oracle is silent it is Chainlink's, as the server read it. */
export function closingPrice(
  core: Core,
  { oraclePublicKey, unitCode }: Pick<MatchedContract, 'oraclePublicKey' | 'unitCode'>,
  oracles: OracleWithTick[],
  guard: PriceGuardStatusDto | undefined,
  now: number,
): ClosingPrice {
  const oracle = oracles.find(({ publicKey }) => publicKey === oraclePublicKey);
  if (!oracle) return { by: 'nobody', silentSinceMs: null };
  const { attestationScaling, latestTick: tick } = oracle;
  const price = (value: number): Price => ({ value, human: value / attestationScaling });
  if (tick && now - tick.messageTimestamp <= SILENT_AFTER_SECONDS) {
    return { by: 'oracle', ...price(core('signedPrice', { oraclePublicKey, tick, now })) };
  }
  const silentSinceMs = tick && tick.messageTimestamp * 1000;
  const { referencePriceUsd = null, referenceUpdatedAtMs: atMs = null } = guard ?? {};
  // Chainlink has a price in dollars only.
  if (unitCode !== 'USD' || referencePriceUsd === null || atMs === null) return { by: 'nobody', silentSinceMs };
  return { by: 'chainlink', ...price(Math.round(referencePriceUsd * attestationScaling)), atMs, silentSinceMs };
}
