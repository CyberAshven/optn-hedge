import fs from 'node:fs';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import type { OracleWithTick } from './api';
import { checkShownPrice, closingPrice, priceText, type ClosingPrice, type ClosingTerms } from './closingPrice';
import { startCore } from './core/core';
import { PriceNow } from './pages/ContractsPage';
import type { PriceGuardStatusDto } from './types';

// A price that the public dollar oracle signed.
const DOLLAR_ORACLE = '02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818';
const SIGNED_AT = 1_798_046_526;
const tick = {
  messageTimestamp: SIGNED_AT,
  priceValue: 18_038,
  rawMessageHex: '3e032c6bbc401e009f401e0076460000',
  signatureHex:
    'aea7c4bb8065b2724192d1fb3c9935333462a90e046a142e038787076dc0e78532117989c0dac28cc64d27bda70243c031df570130cf4034c33af1b893698295',
};
const oracle = (change: object = {}): OracleWithTick =>
  ({ publicKey: DOLLAR_ORACLE, attestationScaling: 100, latestTick: tick, ...change }) as OracleWithTick;
const guard = {
  enabled: true,
  status: 'agrees',
  referencePriceUsd: 185.66375,
  referenceUpdatedAtMs: 1_798_046_900_000,
  referenceWay: 'bnb-chain',
  maxDeviationBps: 200,
} satisfies PriceGuardStatusDto;
const contract: ClosingTerms = {
  oraclePublicKey: DOLLAR_ORACLE,
  unitCode: 'USD',
  lowLiquidationPrice: '13528',
  highLiquidationPrice: '180380',
};

describe('the price of an early close', async () => {
  const core = await startCore(fs.readFileSync(new URL('./core/optn.wasm', import.meta.url)));
  const at = (seconds: number, change: { oracles?: OracleWithTick[]; guard?: object; terms?: object; ahead?: number } = {}) =>
    closingPrice(
      core,
      { ...contract, ...change.terms },
      change.oracles ?? [oracle()],
      { nowMs: (SIGNED_AT + seconds) * 1000, priceGuard: { ...guard, ...change.guard } },
      SIGNED_AT + seconds + (change.ahead ?? 0),
    );
  const byOracle = { by: 'oracle', said: '180.38', text: '180.38', value: 18_038 };
  const byChainlink = { by: 'chainlink', said: '185.66', text: '185.66', value: 18_566, atMs: 1_798_046_900_000 };

  it('is the one of the oracle, and of Chainlink once the oracle has been silent for ten minutes', () => {
    expect(at(600)).toEqual(byOracle);
    expect(at(601)).toEqual({ ...byChainlink, silentSinceMs: SIGNED_AT * 1000 });
    expect(at(0, { oracles: [oracle({ latestTick: null })] })).toEqual({ ...byChainlink, silentSinceMs: null });
  });

  it('is nobody’s when Chainlink has none either', () => {
    const silent = { by: 'nobody', silentSinceMs: SIGNED_AT * 1000 };
    expect(at(601, { guard: { referencePriceUsd: null, referenceUpdatedAtMs: null } })).toEqual(silent);
    expect(closingPrice(core, contract, [oracle()], { nowMs: (SIGNED_AT + 601) * 1000 }, SIGNED_AT + 601)).toEqual(silent);
    expect(at(601, { terms: { unitCode: 'EUR' } })).toEqual(silent);
    expect(at(0, { oracles: [] })).toEqual({ by: 'nobody', silentSinceMs: null });
  });

  it('is refused when the oracle did not sign it', () => {
    const forged = { ...tick, rawMessageHex: tick.rawMessageHex.replace('7646', '7746'), priceValue: 18_039 };
    expect(() => at(600, { oracles: [oracle({ latestTick: forged })] })).toThrow(/signed/);
  });

  it('does not take a wrong clock here for silence of the oracle', () => {
    expect(at(300, { ahead: 300 })).toEqual(byOracle);
    expect(() => at(300, { ahead: 301 })).toThrow('Check this device\'s clock.');
    expect(at(601, { ahead: -601 })).toEqual({ ...byChainlink, silentSinceMs: SIGNED_AT * 1000 });
  });

  it('stays within the limits of the contract', () => {
    const [low, high] = [
      (limit: number) => at(601, { terms: { lowLiquidationPrice: String(limit) } }),
      (limit: number) => at(600, { terms: { highLiquidationPrice: String(limit) } }),
    ];
    expect(low(18_566)).toMatchObject({ said: '185.66', text: '185.66', value: 18_566 });
    expect(low(18_567)).toMatchObject({ said: '185.66', text: '185.67', value: 18_567 });
    expect(high(18_038)).toEqual(byOracle);
    expect(high(18_037)).toEqual({ ...byOracle, text: '180.37', value: 18_037 });
  });

  it('comes with the reason, so that both sides know what they sign', () => {
    const text = (price: ClosingPrice) =>
      renderToStaticMarkup(createElement(PriceNow, { price, unitCode: 'USD' })).replace(/<[^>]+>/g, '');
    expect(text(at(600))).toBe('The oracle says 180.38 USD now.');
    const silent = text(at(601));
    expect(silent).toMatch(/^The oracle has signed no price since .*2026.*\. Chainlink says 185\.66 USD, .*ago\.$/);
    const limit = ' Beyond its limit of 190.00 USD this contract pays the same as at that limit.';
    const terms = { lowLiquidationPrice: '19000' };
    expect(text(at(600, { terms }))).toBe(`The oracle says 180.38 USD now.${limit}`);
    expect(text(at(601, { terms }))).toBe(silent + limit);
    expect(text({ by: 'nobody', silentSinceMs: null })).toContain('You can agree on a refund.');
  });

  it('has as many digits as the oracle signs', () => {
    expect([1, 100, 1_000_000].map((scaling) => priceText(2_065, scaling))).toEqual(['2065', '20.65', '0.002065']);
  });

  it('is not signed when it has been on the page for too long', () => {
    const shownFor = (ms: number) => () => checkShownPrice(SIGNED_AT, SIGNED_AT + ms);
    for (const ms of [0, 90_000, -90_000]) expect(shownFor(ms)).not.toThrow();
    for (const ms of [90_001, -90_001]) expect(shownFor(ms)).toThrow('Try again when the page shows the next one.');
  });
});
