import { describe, expect, it } from 'vitest';
import type { OptionRecord } from './api';
import {
  assetsOf,
  buyPrompt,
  carrierText,
  dollarsAt,
  formatAmount,
  gainAt,
  holderText,
  parseAmount,
  readForm,
  rightText,
  strikePrice,
  swapOf,
  usePrompt,
  writerText,
  type OptionForm,
  type Swap,
} from './options';

const token = { category: 'ab'.repeat(32), symbol: 'TEST-USD', name: 'Test dollar', decimals: 2 };
const put: Swap = { kind: 'put', satoshis: 1_000_000n, dollars: 380n };
const call: Swap = { kind: 'call', satoshis: 1_000_000n, dollars: 420n };
const [END, EXPIRY] = [2_000_000_000, 2_000_600_000];

const recordOf = (swap: Swap, status: OptionRecord['status'] = 'open'): OptionRecord => {
  const { collateral, strike } = assetsOf(swap, token);
  return {
    id: `${'cd'.repeat(32)}:0`,
    kind: swap.kind,
    terms: { writerPubkey: '02', premiumSatoshis: '10000', offerEnd: END, expiry: EXPIRY, strike },
    status,
    coin: { txid: 'cd'.repeat(32), vout: 0, ...collateral },
    createdAtMs: 0,
  };
};

describe('amounts', () => {
  it('are read exactly or not at all', () => {
    expect(parseAmount('0.00000001', 8)).toBe(1n);
    expect(parseAmount(' 21000000 ', 8)).toBe(2_100_000_000_000_000n);
    expect(parseAmount('380,5', 2)).toBe(38_050n);
    expect(parseAmount('7.', 2)).toBe(700n);
    for (const text of ['', '.5', '-1', '1e3', '1.234', '1,000.5', 'abc']) expect(parseAmount(text, 2)).toBeNull();
  });

  it('are written without rounding', () => {
    expect(formatAmount(1n, 8)).toBe('0.00000001');
    expect(formatAmount(1_000_000n, 8)).toBe('0.01');
    expect(formatAmount(123_456_700n, 2, 2)).toBe('1,234,567.00');
    expect(formatAmount(0n, 8)).toBe('0');
    expect(formatAmount(1_234n, 0)).toBe('1,234');
  });

  it('of dollars are rounded to the nearest cent', () => {
    expect(dollarsAt(1_000_000n, 38_049n)).toBe(380n);
    expect(dollarsAt(1_000_000n, 38_050n)).toBe(381n);
  });
});

describe('an option', () => {
  it('is read back from its coin and terms', () => {
    for (const swap of [put, call]) expect(swapOf(recordOf(swap), token)).toEqual(swap);
    expect(strikePrice(put, token)).toBeCloseTo(380);
  });

  it('is no option here when it is about another token', () => {
    const other = { ...token, category: 'ef'.repeat(32) };
    for (const swap of [put, call]) expect(swapOf(recordOf(swap), other)).toBeNull();
    const plain = recordOf(call);
    plain.terms.strike = { satoshis: '1000' };
    expect(swapOf(plain, token)).toBeNull();
    const both = recordOf(put);
    both.terms.strike = recordOf(call).terms.strike;
    expect(swapOf(both, token)).toBeNull();
  });

  it('is not judged by what the server calls it', () => {
    expect(swapOf({ ...recordOf(put), kind: 'call' }, token)?.kind).toBe('put');
  });

  it('pays for its holder below the price of a put and above that of a call', () => {
    expect(gainAt(put, token, 300)).toBeCloseTo(0.8);
    expect(gainAt(put, token, 400)).toBeCloseTo(-0.2);
    expect(gainAt(call, token, 500)).toBeCloseTo(0.8);
    expect(gainAt(call, token, 400)).toBeCloseTo(-0.2);
  });
});

describe('the form', () => {
  const form: OptionForm = { kind: 'put', size: '0.01', strike: '380', premium: '0.0001', offerHours: '22', days: '1', lots: '20' };
  const problem = (change: Partial<OptionForm>) => readForm({ ...form, ...change }, token).problem;

  it('becomes what the contract is built from', () => {
    expect(readForm(form, token)).toEqual({
      swap: put,
      premium: 10_000n,
      offerSeconds: 22 * 3_600,
      holdSeconds: 86_400,
      lots: 20,
    });
  });

  it('says what is wrong on each side of a limit', () => {
    expect(problem({ size: '0.0001' })).toBeUndefined();
    expect(problem({ size: '0.00009999' })).toContain('at least 0.0001 BCH');
    expect(problem({ premium: '0.00000546' })).toBeUndefined();
    expect(problem({ premium: '0.00000545' })).toContain('premium');
    expect(problem({ strike: '0.5' })).toBeUndefined();
    expect(problem({ strike: '0.49' })).toContain('too low');
    expect(problem({ strike: '' })).toContain('price of one BCH');
    expect(problem({ offerHours: '1' })).toBeUndefined();
    expect(problem({ offerHours: '0' })).toContain('1 hour');
    expect(problem({ offerHours: '23' })).toContain('2 hours after');
    expect(problem({ days: '365' })).toBeUndefined();
    expect(problem({ days: '366' })).toContain('365 days');
    expect(problem({ days: '1.5' })).toContain('365 days');
    expect(problem({ lots: '0' })).toContain('1 to 20');
    expect(problem({ lots: '21' })).toContain('1 to 20');
  });
});

describe('the sentences', () => {
  it('tell the buyer what the right is', () => {
    expect(rightText(put, token)).toBe('sell 0.01 BCH for 3.80 TEST-USD');
    expect(rightText(call, token)).toBe('buy 0.01 BCH for 4.20 TEST-USD');
    const bought = recordOf(put, 'bought');
    expect(holderText(bought, put, token, EXPIRY - 1)).toMatch(/^You may sell 0\.01 BCH/);
    expect(holderText(bought, put, token, EXPIRY)).toMatch(/^The time is over/);
  });

  it('name the BCH that dollars sit on', () => {
    const satoshisOf = (assets: { satoshis: string }) => `${formatAmount(BigInt(assets.satoshis), 8)} BCH`;
    expect(carrierText(put)).toContain(satoshisOf(assetsOf(put, token).collateral));
    expect(carrierText(call)).toContain(satoshisOf(assetsOf(call, token).strike));
    // Only the holder of a right to buy pays for it when they use it.
    expect(holderText(recordOf(call, 'bought'), call, token, 0)).toContain(carrierText(call));
    expect(usePrompt(call, token)).toBe(`Use your option: buy 0.01 BCH for 4.20 TEST-USD. ${carrierText(call)}`);
    expect(holderText(recordOf(put, 'bought'), put, token, 0)).not.toContain('sit on');
    expect(usePrompt(put, token)).toBe('Use your option: sell 0.01 BCH for 3.80 TEST-USD.');
  });

  it('say before the buyer pays that nobody acts for them', () => {
    const prompt = buyPrompt(recordOf(put).terms, put, token);
    expect(prompt).toMatch(/^Pay 0\.0001 BCH for the right to sell 0\.01 BCH for 3\.80 TEST-USD until .*\. Nobody uses it for you\./);
  });

  it('tell the writer what is locked and what comes for it', () => {
    const text = (swap: Swap, status: OptionRecord['status'], now = 0) => writerText(recordOf(swap, status), swap, token, now);
    expect(text(put, 'open', END - 1)).toMatch(/^On offer until .* you get 0\.0001 BCH at once/);
    expect(text(put, 'open', END)).toContain('Your 3.80 TEST-USD come back');
    expect(text(call, 'bought', EXPIRY - 1)).toMatch(/may take your 0\.01 BCH and pay you 4\.20 TEST-USD/);
    expect(text(call, 'bought', EXPIRY)).toMatch(/can still take them and pay you 4\.20 TEST-USD\. Your 0\.01 BCH come back/);
    expect(text(put, 'exercised')).toBe('The buyer used it: you got 0.01 BCH for your 3.80 TEST-USD.');
    expect(text(call, 'expired')).toContain('you keep the 0.0001 BCH');
  });
});
