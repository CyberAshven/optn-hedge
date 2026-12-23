import { describe, expect, it } from 'vitest';
import type { OptionRecord } from './api';
import {
  MAX_AT_ONCE,
  STATUS,
  assetsOf,
  bchText,
  buyPrompt,
  carrierText,
  dollarsAt,
  fairShare,
  formatAmount,
  gainAt,
  groupText,
  groupsOf,
  isLive,
  noPlanText,
  parseAmount,
  plansFor,
  readForm,
  rightText,
  strikePrice,
  swapOf,
  timeField,
  timeText,
  usePrompt,
  usualEnd,
  usualPremium,
  type OptionForm,
  type Swap,
} from './options';

const token = { category: 'ab'.repeat(32), symbol: 'TEST-USD', name: 'Test dollar', decimals: 2 };
const put: Swap = { kind: 'put', satoshis: 1_000_000n, dollars: 380n };
const call: Swap = { kind: 'call', satoshis: 1_000_000n, dollars: 420n };
const [END, EXPIRY] = [2_000_000_000, 2_000_600_000];

let count = 0;
interface Change {
  status?: OptionRecord['status'];
  holderPubkey?: string;
  payout?: OptionRecord['payout'];
  terms?: Partial<OptionRecord['terms']>;
}
/** Another option with these numbers. */
const recordOf = (swap: Swap, { terms, ...change }: Change = {}): OptionRecord => {
  count += 1;
  const { collateral, strike } = assetsOf(swap, token);
  const txid = count.toString(16).padStart(64, '0');
  return {
    id: `${txid}:0`,
    kind: swap.kind,
    terms: { writerPubkey: 'writer', premiumSatoshis: '10000', offerEnd: END, expiry: EXPIRY, strike, ...terms },
    status: 'open',
    coin: { txid, vout: 0, ...collateral },
    createdAtMs: 0,
    ...change,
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
  const NOW = 1_999_987_200;
  const form: OptionForm = {
    kind: 'put',
    size: '0.01',
    strike: '380',
    premium: '0.0001',
    offerHours: '22',
    end: timeField(NOW + 86_400),
    lots: '20',
  };
  const problem = (change: Partial<OptionForm>) => readForm({ ...form, ...change }, token, NOW).problem;
  const endsAfter = (seconds: number) => problem({ end: timeField(NOW + seconds) });

  it('becomes what the contract is built from', () => {
    expect(readForm(form, token, NOW)).toEqual({
      swap: put,
      premium: 10_000n,
      offerEnd: NOW + 22 * 3_600,
      expiry: NOW + 86_400,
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
    expect(problem({ offerHours: '1.5' })).toContain('1 hour');
    expect(endsAfter(86_400 - 60)).toContain('2 hours after');
    expect(problem({ end: '' })).toContain('day and the time');
    expect(endsAfter(365 * 86_400)).toBeUndefined();
    expect(endsAfter(365 * 86_400 + 60)).toContain('at most 365 days');
    expect(problem({ lots: '0' })).toContain('1 to 20');
    expect(problem({ lots: '21' })).toContain('1 to 20');
  });

  it('starts from the same end for everybody who opens it on one day', () => {
    const noon = Date.UTC(2030, 4, 8, 12) / 1000;
    expect(usualEnd(Date.UTC(2030, 4, 1) / 1000, 7)).toBe(noon);
    expect(usualEnd(Date.UTC(2030, 4, 1, 23, 59, 59) / 1000, 7)).toBe(noon);
    expect(usualEnd(Date.UTC(2030, 4, 2) / 1000, 7)).toBe(noon + 86_400);
    for (const month of [0, 6]) {
      const moment = Date.UTC(2030, month, 8, 12, 34) / 1000;
      expect(new Date(timeField(moment)).getTime()).toBe(moment * 1000);
    }
  });

  it('starts from a premium that is about fair', () => {
    // Worked out with the error function of another language.
    expect(fairShare('call', 1, 28 * 86_400)).toBeCloseTo(0.077226, 6);
    expect(fairShare('put', 1, 28 * 86_400)).toBeCloseTo(0.077226, 6);
    expect(fairShare('put', 0.95, 7 * 86_400)).toBeCloseTo(0.017843, 6);
    expect(fairShare('call', 1.05, 7 * 86_400)).toBeCloseTo(0.019535, 6);
    const typed = { kind: 'put', size: '0.01', strike: '380', end: timeField(NOW + 7 * 86_400) } as const;
    expect(usualPremium(typed, 400, NOW)).toBe('0.000178');
    // Almost worthless, but the contract wants this much.
    expect(usualPremium({ ...typed, strike: '100' }, 400, NOW)).toBe('0.00000546');
    expect(usualPremium(typed, null, NOW)).toBe('');
    for (const change of [{ size: '' }, { strike: '' }, { strike: '0' }, { end: '' }, { end: timeField(NOW - 60) }]) {
      expect(usualPremium({ ...typed, ...change }, 400, NOW)).toBe('');
    }
  });
});

describe('a purchase', () => {
  const size = (satoshis: bigint, price = 38_000n): Swap => ({ kind: 'put', satoshis, dollars: dollarsAt(satoshis, price) });
  const offer = (swap: Swap, premium: number, expiry = EXPIRY) =>
    recordOf(swap, { terms: { premiumSatoshis: String(premium), expiry } });
  const plan = (market: OptionRecord[], satoshis: bigint, notBefore = 0) =>
    plansFor(market, { kind: 'put', satoshis }, notBefore, token);

  it('takes the cheapest offers for the same BCH, whatever their size', () => {
    const market = [offer(size(1_000_000n), 12_000), offer(size(2_000_000n), 20_000), offer(size(1_000_000n), 11_000)];
    const [found] = plan(market, 3_000_000n);
    expect(found.offers).toEqual([market[1], market[2]]);
    expect(found).toMatchObject({ price: 380, premium: 31_000n, expiry: EXPIRY });
    expect(found.swap).toEqual(size(3_000_000n));
  });

  it('is never for more BCH than asked for', () => {
    const market = [offer(size(2_000_000n), 20_000), offer(size(1_000_000n), 12_000)];
    expect(plan(market, 2_999_999n)[0].offers).toEqual([market[0]]);
    expect(plan(market, 1_999_999n)[0].offers).toEqual([market[1]]);
    expect(plan(market, 999_999n)).toEqual([]);
  });

  it('fits in one message to the wallet', () => {
    const market = Array.from({ length: MAX_AT_ONCE + 2 }, () => offer(size(1_000_000n), 10_000));
    const [found] = plan(market, 50_000_000n);
    expect(found.offers).toHaveLength(MAX_AT_ONCE);
    expect(found.swap.satoshis).toBe(BigInt(MAX_AT_ONCE) * 1_000_000n);
  });

  it('runs at least as long as asked for, and says when its first right ends', () => {
    const market = [offer(size(1_000_000n), 10_000, EXPIRY), offer(size(1_000_000n), 20_000, EXPIRY + 60)];
    expect(plan(market, 2_000_000n, EXPIRY)[0]).toMatchObject({ expiry: EXPIRY, premium: 30_000n });
    expect(plan(market, 2_000_000n, EXPIRY + 1)[0]).toMatchObject({ expiry: EXPIRY + 60, premium: 20_000n });
    expect(plan(market, 2_000_000n, EXPIRY + 61)).toEqual([]);
  });

  it('prefers more time, then more BCH, at the same cost', () => {
    const market = [
      offer(size(1_000_000n), 10_000),
      offer(size(2_000_000n), 20_000),
      offer(size(1_000_000n), 10_000, EXPIRY + 60),
    ];
    expect(plan(market, 1_000_000n)[0].offers).toEqual([market[2]]);
    expect(plan(market, 3_000_000n)[0].offers).toEqual([market[2], market[1]]);
  });

  it('keeps prices and kinds apart and lists the most useful price first', () => {
    const puts = [size(1_000_000n, 36_000n), size(1_000_000n, 38_000n)].map((swap) => offer(swap, 10_000));
    const calls = [440n, 420n].map((dollars) => recordOf({ ...call, dollars }));
    const prices = (kind: Swap['kind']) =>
      plansFor([...puts, ...calls], { kind, satoshis: 5_000_000n }, 0, token).map(({ price }) => price);
    expect(prices('put')).toEqual([380, 360]);
    expect(prices('call')).toEqual([420, 440]);
  });

  it('says what there is when nothing fits', () => {
    expect(noPlanText([recordOf(call)], 'put', token)).toMatch(/^Nothing is on offer\./);
    const market = [offer(size(2_000_000n), 1_000, EXPIRY + 60), offer(size(1_000_000n), 1_000)];
    expect(noPlanText(market, 'put', token)).toBe(
      `Nothing fits. The smallest one on offer is for 0.01 BCH, and the last one ends ${timeText(EXPIRY + 60)}.`,
    );
  });

  it('is shown in the wallet with what it costs and gives', () => {
    const [found] = plan([offer(put, 10_000), offer(put, 12_000)], 2_000_000n);
    const right = 'sell 0.02 BCH for 7.60 TEST-USD';
    expect(buyPrompt(found, token)).toBe(`Pay 0.00022 BCH for the right to ${right} until ${timeText(EXPIRY)}.`);
  });
});

describe('my options', () => {
  const keys = ['me', 'also me'];
  const bought = (change: Change = {}) => recordOf(put, { status: 'bought', holderPubkey: 'me', ...change });
  const sizes = (options: OptionRecord[]) => groupsOf(options, keys, token).map((group) => group.options.length);

  it('are together when one signature can use them all', () => {
    const from = (writerPubkey: string, premiumSatoshis: string) => bought({ terms: { writerPubkey, premiumSatoshis } });
    expect(sizes([from('one', '10000'), from('two', '12000')])).toEqual([2]);
    expect(sizes([bought(), bought({ holderPubkey: 'also me' })])).toEqual([1, 1]);
    expect(sizes([bought(), bought({ terms: { expiry: EXPIRY + 60 } })])).toEqual([1, 1]);
    expect(sizes([bought(), bought({ status: 'exercised' })])).toEqual([1, 1]);
    expect(sizes([bought(), recordOf({ ...put, dollars: 381n }, { status: 'bought', holderPubkey: 'me' })])).toEqual([1, 1]);
  });

  it('are together when one signature can take them all back', () => {
    expect(sizes([recordOf(put), recordOf(put)])).toEqual([2]);
    for (const terms of [{ premiumSatoshis: '10001' }, { offerEnd: END + 1 }, { writerPubkey: 'also me' }]) {
      expect(sizes([recordOf(put), recordOf(put, { terms })])).toEqual([1, 1]);
    }
  });

  it('know whether they were bought or written', () => {
    const sold = recordOf(put, { status: 'bought', holderPubkey: 'somebody' });
    expect(groupsOf([sold, bought()], keys, token).map(({ isHolder }) => isHolder)).toEqual([false, true]);
    const live = Object.keys(STATUS).filter((status) => isLive(bought({ status: status as OptionRecord['status'] })));
    expect(live).toEqual(['open', 'bought']);
  });
});

describe('the sentences', () => {
  const text = (options: OptionRecord[], now = 0) => groupText(groupsOf(options, ['me'], token)[0], token, now);
  const two = (swap: Swap, change: Change) => [recordOf(swap, change), recordOf(swap, change)];
  const held = (swap: Swap, status: OptionRecord['status'], change: Change = {}) =>
    two(swap, { status, holderPubkey: 'me', ...change });

  it('tell the holder that the right pays out by itself', () => {
    expect(rightText(put, token)).toBe('sell 0.01 BCH for 3.80 TEST-USD');
    expect(rightText(call, token)).toBe('buy 0.01 BCH for 4.20 TEST-USD');
    expect(text(held(put, 'bought'), EXPIRY - 1)).toBe(
      `Yours until ${timeText(EXPIRY)}. If it is worth something then, a bot pays you out within about half a day.`,
    );
    expect(text(held(put, 'bought'), EXPIRY)).toMatch(/^The time is over\. .* half a day/);
    expect(text(held(put, 'exercised'))).toBe('You used it: sell 0.02 BCH for 7.60 TEST-USD.');
    expect(text(held(call, 'expired'))).toContain('The premium was the whole cost');
  });

  it('tell the holder what came to them after the end', () => {
    const paid = (swap: Swap, payout: OptionRecord['payout']) => text(held(swap, 'settled', { payout }));
    const dollars = { satoshis: '1000', token: { category: token.category, amount: '41' } };
    expect(paid(put, dollars)).toBe('Paid out at the end: you got 0.82 TEST-USD.');
    expect(paid(call, { satoshis: '150000' })).toBe('Paid out at the end: you got 0.003 BCH.');
  });

  it('name the BCH that dollars sit on', () => {
    const satoshisOf = (assets: { satoshis: string }, options = 1n) => bchText(BigInt(assets.satoshis) * options);
    expect(carrierText).toContain(satoshisOf(assetsOf(put, token).collateral));
    // Only the holder of a right to buy pays for it when they use it, for each option.
    const besides = ` The dollars need ${satoshisOf(assetsOf(call, token).strike, 2n)} to sit on, which you pay as well.`;
    expect(usePrompt(call, 2, token)).toBe(`Use 2 options: buy 0.02 BCH for 8.40 TEST-USD.${besides}`);
    expect(usePrompt(put, 1, token)).toBe('Use your option: sell 0.01 BCH for 3.80 TEST-USD.');
  });

  it('tell the writer what is locked and what comes for it', () => {
    const wrote = (swap: Swap, status: OptionRecord['status'], now = 0) => text(two(swap, { status }), now);
    expect(wrote(put, 'open', END - 1)).toMatch(/^On offer until .*, for 0\.0002 BCH, which you get at once/);
    expect(wrote(put, 'open', END)).toContain('Your 7.60 TEST-USD come back');
    expect(wrote(call, 'bought', EXPIRY - 1)).toMatch(/may take your 0\.02 BCH and pay you 8\.40 TEST-USD/);
    expect(wrote(call, 'bought', EXPIRY)).toMatch(/may still take your 0\.02 BCH and pay you 8\.40 TEST-USD\. Otherwise/);
    for (const status of ['exercised', 'settled'] as const) {
      expect(wrote(put, status)).toBe('Used: you got 0.02 BCH for your 7.60 TEST-USD.');
    }
    expect(wrote(call, 'expired')).toContain('you keep the 0.0002 BCH');
  });
});
