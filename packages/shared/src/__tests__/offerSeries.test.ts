import { describe, expect, it } from 'vitest';
import { buildOfferTerms, maxOfferWindowSeconds, offerShapeForSeries } from '../offerSeries.js';
import { requiredOfferSatoshis } from '../offerCovenant.js';
import { ORACLE_CATALOG } from '../oracles.js';
import { parseSeriesId } from '../series.js';

const DAY = 86_400;
const shapeOf = (seriesId: string) => offerShapeForSeries(parseSeriesId(seriesId), ORACLE_CATALOG[0]);

describe('how long an offer may rest', () => {
  it('is shorter where the owner can be liquidated by a smaller move', () => {
    const longest = (product: string, side: 'short' | 'long') =>
      maxOfferWindowSeconds(shapeOf(`USD-${product}-30D`), side) / DAY;
    expect(longest('LONG_4X', 'long')).toBe(1); // 25% down
    expect(longest('LONG_2X', 'long')).toBe(3); // 50% down
    expect(longest('HEDGE', 'long')).toBe(3);
    expect(longest('SHORT_2X', 'short')).toBe(3); // 100% up
    expect(longest('HEDGE', 'short')).toBe(7);
    expect(longest('LONG_4X', 'short')).toBe(7);
  });

  it('is never more than half the contract, to the second', () => {
    const shape = shapeOf('USD-HEDGE-1D');
    expect(maxOfferWindowSeconds(shape, 'short')).toBe(DAY / 2);
    const terms = (validForSeconds: number) =>
      buildOfferTerms({
        shape,
        side: 'short',
        ownerPubkey: ORACLE_CATALOG[0].publicKey,
        lots: 10,
        limitPremiumBps: 0,
        referencePrice: 40_000,
        priceRangeBps: 300,
        nowSeconds: 1_760_000_000,
        validForSeconds,
        feeBps: 10,
      });
    expect(terms(DAY / 2).validUntil).toBe(1_760_000_000 + DAY / 2);
    expect(() => terms(DAY / 2 + 1)).toThrow(/from 600 to 43200/);
    expect(terms(600).validUntil).toBe(1_760_000_600);
    expect(() => terms(599)).toThrow(/from 600 to 43200/);
  });

  it('locks one fixed cost for every fill there can be, also an odd last one', () => {
    const satoshis = (lots: number, minFillLots: number) => {
      const terms = buildOfferTerms({
        shape: shapeOf('USD-HEDGE-7D'),
        side: 'short',
        ownerPubkey: ORACLE_CATALOG[0].publicKey,
        lots,
        minFillLots,
        limitPremiumBps: 0,
        referencePrice: 40_000,
        priceRangeBps: 300,
        nowSeconds: 1_760_000_000,
        validForSeconds: DAY,
        feeBps: 0,
      });
      return { required: requiredOfferSatoshis(terms), fixedCost: BigInt(terms.fixedCostSatoshis) };
    };
    const whole = satoshis(10, 10);
    for (const [minFillLots, fills] of [
      [9, 2],
      [5, 2],
      [4, 3],
      [3, 4],
      [1, 10],
    ]) {
      const extra = satoshis(10, minFillLots).required - whole.required;
      const fixedCosts = whole.fixedCost * BigInt(fills - 1);
      // Plus at most a few sats per fill for rounding.
      expect(extra).toBeGreaterThanOrEqual(fixedCosts);
      expect(extra).toBeLessThan(fixedCosts + BigInt(4 * fills));
    }
  });
});
