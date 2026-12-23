import { describe, expect, it } from 'vitest';
import {
  BasketError,
  DEFAULT_BASKET_POLICY,
  aggregateBasket,
  type PriceObservation,
  type StablecoinQuote,
} from '../priceFeeds.js';
import { decodeLatestRoundData } from '../chainlink.js';

const NOW = 1_796_682_300_000;

const usd = (source: string, priceUsd: number, extra: Partial<PriceObservation> = {}): PriceObservation => ({
  source,
  group: 'usd_exchange',
  priceUsd,
  observedAtMs: NOW - 1_000,
  spreadFraction: 0.001,
  ...extra,
});
const oracle = (source: string, priceUsd: number, extra: Partial<PriceObservation> = {}): PriceObservation => ({
  source,
  group: 'oracle_network',
  priceUsd,
  observedAtMs: NOW - 1_000,
  ...extra,
});
const usdt = (source: string, priceUsdt: number): StablecoinQuote => ({
  source,
  priceUsdt,
  observedAtMs: NOW - 1_000,
  spreadFraction: 0.0005,
});
const rate = (source: string, priceUsd: number) => usd(source, priceUsd, { spreadFraction: undefined });

describe('price basket aggregation', () => {
  it('takes the median of group medians', () => {
    const r = aggregateBasket({
      observations: [usd('coinbase', 187.7), usd('kraken', 187.8), usd('bitstamp', 188.0), oracle('chainlink', 187.9), oracle('gp', 188.1)],
      stablecoinQuotes: [usdt('binance', 188.0), usdt('okx', 188.1)],
      usdtUsdRates: [rate('kraken-usdt', 0.9994), rate('coinbase-usdt', 0.9994), rate('bitstamp-usdt', 0.9993)],
      nowMs: NOW,
    });
    expect(r.groupMedians.usd_exchange).toBeCloseTo(187.8, 6);
    expect(r.groupMedians.oracle_network).toBeCloseTo(188.0, 6);
    expect(r.groupMedians.stablecoin_exchange).toBeCloseTo(188.05 * 0.9994, 6);
    // Median of (187.8, 188.0, 187.937...) is the stablecoin group.
    expect(r.priceUsd).toBeCloseTo(188.05 * 0.9994, 6);
    expect(r.usdtUsd).toBeCloseTo(0.9994, 6);
  });

  it('drops an outlier venue (Binance.US-style stale print)', () => {
    const r = aggregateBasket({
      observations: [usd('coinbase', 187.7), usd('kraken', 187.8), usd('bitstamp', 188.0), usd('binance.us', 183.8)],
      nowMs: NOW,
    });
    expect(r.rejected).toContainEqual({ source: 'binance.us', group: 'usd_exchange', reason: 'outlier vs median' });
    expect(r.priceUsd).toBeCloseTo(187.8, 6);
  });

  it('outlier threshold is exact at the boundary', () => {
    const base = [usd('a', 100), usd('b', 100), usd('c', 100)];
    const at = aggregateBasket({ observations: [...base, usd('edge', 101)], nowMs: NOW });
    expect(at.accepted.map((a) => a.source)).toContain('edge');
    const over = aggregateBasket({ observations: [...base, usd('edge', 101.0001)], nowMs: NOW });
    expect(over.rejected.map((r) => r.source)).toContain('edge');
  });

  it('rejects stale and wide-spread inputs at +1 ms / +epsilon', () => {
    const maxAge = DEFAULT_BASKET_POLICY.maxAgeMs;
    const r = aggregateBasket({
      observations: [
        usd('a', 100),
        usd('b', 100),
        usd('fresh-edge', 100, { observedAtMs: NOW - maxAge }),
        usd('stale', 100, { observedAtMs: NOW - maxAge - 1 }),
        usd('spread-edge', 100, { spreadFraction: DEFAULT_BASKET_POLICY.maxSpreadFraction }),
        usd('wide', 100, { spreadFraction: DEFAULT_BASKET_POLICY.maxSpreadFraction + 1e-9 }),
      ],
      nowMs: NOW,
    });
    const acceptedSources = r.accepted.map((a) => a.source);
    expect(acceptedSources).toEqual(expect.arrayContaining(['fresh-edge', 'spread-edge']));
    expect(r.rejected).toContainEqual({ source: 'stale', group: 'usd_exchange', reason: 'stale' });
    expect(r.rejected).toContainEqual({ source: 'wide', group: 'usd_exchange', reason: 'spread too wide' });
  });

  it('per-source maxAgeMs lets Chainlink be older than exchanges', () => {
    const r = aggregateBasket({
      observations: [usd('a', 100), usd('b', 100), oracle('chainlink', 100, { observedAtMs: NOW - 900_000, maxAgeMs: 960_000 })],
      nowMs: NOW,
    });
    expect(r.accepted.map((a) => a.source)).toContain('chainlink');
  });

  it('requires the quorum: 3 inputs including 2 real-USD exchanges', () => {
    expect(() =>
      aggregateBasket({ observations: [usd('a', 100), oracle('x', 100), oracle('y', 100)], nowMs: NOW }),
    ).toThrow(BasketError);
    expect(() => aggregateBasket({ observations: [usd('a', 100), usd('b', 100)], nowMs: NOW })).toThrow(
      /Quorum not met/,
    );
    expect(
      aggregateBasket({ observations: [usd('a', 100), usd('b', 100), oracle('x', 100)], nowMs: NOW }).priceUsd,
    ).toBe(100);
  });

  it('drops every USDT book when USDT/USD is off peg', () => {
    const r = aggregateBasket({
      observations: [usd('a', 100), usd('b', 100), usd('c', 100)],
      stablecoinQuotes: [usdt('binance', 101.5), usdt('okx', 101.5)],
      usdtUsdRates: [rate('k', 0.985), rate('c', 0.985)],
      nowMs: NOW,
    });
    expect(r.groupMedians.stablecoin_exchange).toBeUndefined();
    expect(r.rejected.filter((x) => x.group === 'stablecoin_exchange')).toHaveLength(2);
    expect(r.usdtUsd).toBeNull();
  });

  it('drops USDT books with fewer than two live USDT/USD rates', () => {
    const r = aggregateBasket({
      observations: [usd('a', 100), usd('b', 100), usd('c', 100)],
      stablecoinQuotes: [usdt('binance', 100)],
      usdtUsdRates: [rate('k', 1)],
      nowMs: NOW,
    });
    expect(r.rejected).toContainEqual({ source: 'binance', group: 'stablecoin_exchange', reason: 'fewer than 2 live USDT/USD rates' });
  });

  it('needs two agreeing groups to sign a jump larger than 10%', () => {
    const obs = [usd('a', 120), usd('b', 120), usd('c', 120)];
    expect(() => aggregateBasket({ observations: obs, nowMs: NOW, lastSignedPriceUsd: 100 })).toThrow(
      /only 1 source group confirms/,
    );
    const confirmed = aggregateBasket({
      observations: [...obs, oracle('chainlink', 120)],
      nowMs: NOW,
      lastSignedPriceUsd: 100,
    });
    expect(confirmed.priceUsd).toBe(120);
    // Exactly 10% is not a jump that needs confirmation.
    expect(aggregateBasket({ observations: [usd('a', 110), usd('b', 110), usd('c', 110)], nowMs: NOW, lastSignedPriceUsd: 100 }).priceUsd).toBe(110);
  });

  it('refuses a price outside the difficulty reference band', () => {
    const obs = [usd('a', 188), usd('b', 188), usd('c', 188)];
    expect(aggregateBasket({ observations: obs, nowMs: NOW, difficultyReferenceUsd: 198 }).priceUsd).toBe(188);
    expect(() => aggregateBasket({ observations: obs, nowMs: NOW, difficultyReferenceUsd: 1000 })).toThrow(
      /difficulty reference band/,
    );
  });
});

describe('Chainlink latestRoundData decoding', () => {
  const word = (n: bigint) => (n < 0n ? (1n << 256n) + n : n).toString(16).padStart(64, '0');

  it('decodes answer and updatedAt (8 decimals)', () => {
    const hex = `0x${word(73786976294838330750n)}${word(18793477076n)}${word(1796682230n)}${word(1796682230n)}${word(73786976294838330750n)}`;
    const r = decodeLatestRoundData(hex, 8);
    expect(r.price).toBeCloseTo(187.93477076, 8);
    expect(r.updatedAtMs).toBe(1_796_682_230_000);
  });

  it('rejects a non-positive answer and malformed results', () => {
    const neg = `0x${word(1n)}${word(-5n)}${word(1n)}${word(1n)}${word(1n)}`;
    expect(() => decodeLatestRoundData(neg, 8)).toThrow(/Non-positive/);
    expect(() => decodeLatestRoundData('0x1234', 8)).toThrow(/length/);
  });
});
