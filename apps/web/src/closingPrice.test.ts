import fs from 'node:fs';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import type { OracleWithTick } from './api';
import { closingPrice, type ClosingPrice } from './closingPrice';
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
const contract = { oraclePublicKey: DOLLAR_ORACLE, unitCode: 'USD' };

describe('the price of an early close', async () => {
  const core = await startCore(fs.readFileSync(new URL('./core/optn.wasm', import.meta.url)));
  const at = (seconds: number, oracles = [oracle()], reference: PriceGuardStatusDto | undefined = guard) =>
    closingPrice(core, contract, oracles, reference, SIGNED_AT + seconds);
  const byChainlink = { by: 'chainlink', value: 18_566, human: 185.66, atMs: 1_798_046_900_000 };

  it('is the one of the oracle, and of Chainlink once the oracle has been silent for ten minutes', () => {
    expect(at(600)).toEqual({ by: 'oracle', value: 18_038, human: 180.38 });
    expect(at(601)).toEqual({ ...byChainlink, silentSinceMs: SIGNED_AT * 1000 });
    expect(at(0, [oracle({ latestTick: null })])).toEqual({ ...byChainlink, silentSinceMs: null });
  });

  it('is nobody’s when Chainlink has none either', () => {
    const silent = { by: 'nobody', silentSinceMs: SIGNED_AT * 1000 };
    expect(at(601, [oracle()], { ...guard, referencePriceUsd: null, referenceUpdatedAtMs: null })).toEqual(silent);
    expect(closingPrice(core, contract, [oracle()], undefined, SIGNED_AT + 601)).toEqual(silent);
    expect(closingPrice(core, { ...contract, unitCode: 'EUR' }, [oracle()], guard, SIGNED_AT + 601)).toEqual(silent);
    expect(at(0, [])).toEqual({ by: 'nobody', silentSinceMs: null });
  });

  it('is refused when the oracle did not sign it', () => {
    const forged = { ...tick, rawMessageHex: tick.rawMessageHex.replace('7646', '7746'), priceValue: 18_039 };
    expect(() => at(600, [oracle({ latestTick: forged })])).toThrow(/signed/);
  });

  it('comes with the reason, so that both sides know what they sign', () => {
    const text = (price: ClosingPrice) =>
      renderToStaticMarkup(createElement(PriceNow, { price, unitCode: 'USD' })).replace(/<[^>]+>/g, '');
    expect(text(at(600))).toBe('The oracle says 180.38 USD now.');
    const silent = text(at(601));
    expect(silent).toMatch(/^The oracle has signed no price since .*2026.*\. Chainlink says 185\.66 USD, /);
    expect(text({ by: 'nobody', silentSinceMs: null })).toContain('You can agree on a refund.');
  });
});
