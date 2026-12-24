import fs from 'node:fs';
import { describe, expect, it } from 'vitest';
import type { OptionRecord } from './api';
import { startCore } from './core/core';
import {
  MAX_AT_ONCE,
  USUAL_DAYS,
  USUAL_OFFER_HOURS,
  STATUS,
  assetsOf,
  bchText,
  buyPrompt,
  carrierText,
  completeForm,
  dollarsAt,
  formatAmount,
  gainAt,
  groupText,
  groupsOf,
  isLive,
  noPlanText,
  parseAmount,
  plansFor,
  readForm,
  readWish,
  rightText,
  strikePrice,
  swapOf,
  timeField,
  timeText,
  typeInto,
  usePrompt,
  writePrompt,
  type OptionForm,
  type Swap,
} from './options';

const core = await startCore(fs.readFileSync(new URL('./core/optn.wasm', import.meta.url)));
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

const NOW = 1_999_987_200;

describe('the form', () => {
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

  it('tells the wallet everything a writer agrees to', () => {
    const read = readForm(form, token, NOW);
    if (read.problem !== undefined) throw new Error(read.problem);
    const [end, paid] = [timeText(read.expiry), 'a buyer may pay you 0.01 BCH for it.'];
    expect(writePrompt(read, token)).toBe(
      `Lock 3.80 TEST-USD in each of 20 options and ask 0.0001 BCH each. Until ${end} ${paid}`,
    );
    expect(writePrompt({ ...read, lots: 1 }, token)).toBe(
      `Lock 3.80 TEST-USD in an option and ask 0.0001 BCH. Until ${end} ${paid}`,
    );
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

  it('shows a moment the way the field has it, in summer and in winter', () => {
    for (const month of [0, 6]) {
      const moment = Date.UTC(2030, month, 8, 12, 34) / 1000;
      expect(new Date(timeField(moment)).getTime()).toBe(moment * 1000);
    }
  });
});

describe('what the writer has not typed', () => {
  const complete = (typed: Partial<OptionForm>, market: number | null = 400, kind: Swap['kind'] = 'put', now = NOW) =>
    completeForm(core, kind, typed, market, token, now);
  const usualEnd = (now: number) => new Date(complete({}, null, 'put', now).end).getTime() / 1000;

  it('starts from a round price a little away from the market', () => {
    expect(complete({}, 182.55).strike).toBe('175');
    expect(complete({}, 182.55, 'call').strike).toBe('190');
    expect(complete({}, 0.83).strike).toBe('0.8');
    for (const kind of ['put', 'call'] as const) {
      expect(complete({}, null, kind)).toMatchObject({ strike: '', premium: '' });
    }
    const dear = readForm(complete({}, 1_820), token, NOW);
    expect(dear).toMatchObject({ lots: 5, swap: { satoshis: 1_000_000n, dollars: 1_750n } });
  });

  it('starts from the Friday that others choose too', () => {
    const friday = Date.UTC(2030, 4, 10, 12) / 1000;
    const longest = 7 * 86_400;
    // The offer stands for a day, and then the option runs for a week.
    expect(usualEnd(friday - 8 * 86_400)).toBe(friday);
    expect(usualEnd(friday - 8 * 86_400 + 1)).toBe(friday + longest);
    expect(usualEnd(friday - 8 * 86_400 - longest + 1)).toBe(friday);
  });

  it('starts from a premium that is about fair', () => {
    const typed = { strike: '380', end: timeField(NOW + 7 * 86_400) };
    expect(complete(typed).premium).toBe('0.000196');
    // Almost worthless, but the contract wants this much.
    expect(complete({ ...typed, strike: '100' }).premium).toBe('0.00000546');
    const nothing = [{ size: '' }, { strike: '' }, { strike: '0' }, { end: '' }, { end: timeField(NOW - 60) }];
    for (const change of [...nothing, { size: '9'.repeat(20) }, { strike: '9'.repeat(30) }]) {
      expect(complete({ ...typed, ...change }).premium).toBe('');
    }
  });

  it('is never put in the place of what they typed', () => {
    const typed = { size: '2', strike: '181.5', premium: '0.5', offerHours: '5', end: '2031-01-01T10:00', lots: '3' };
    expect(complete(typed)).toEqual({ kind: 'put', ...typed });
    expect(complete({ premium: '' }).premium).toBe('');
  });

  it('does not change the right any more once they have typed something', () => {
    const shown = complete({});
    const typed = typeInto({}, shown, { premium: '0.001' });
    const later = NOW + 30 * 86_400;
    expect(complete(typed, 500, 'put', later)).toEqual({ ...shown, premium: '0.001' });
    // Without a premium of their own, it still follows the market.
    const cheaper = complete(typeInto({}, shown, { lots: '1' }), 500);
    expect(cheaper).toEqual({ ...shown, lots: '1', premium: cheaper.premium });
    expect(Number(cheaper.premium)).toBeLessThan(Number(shown.premium));
    // What they type counts, also when it is one of the two, or nothing at all.
    const again = typeInto(typed, { ...shown, strike: '390' }, { end: '2031-01-01T10:00' });
    expect(again).toEqual({ strike: shown.strike, end: '2031-01-01T10:00', premium: '0.001' });
    expect(typeInto(typed, shown, { strike: '' }).strike).toBe('');
    // A price that nobody knew yet can still come.
    expect(typeInto({}, complete({}, null), { lots: '1' })).not.toHaveProperty('strike');
  });

  it('fits a buyer who typed nothing either', () => {
    const wish = readWish('0.05', String(USUAL_DAYS));
    for (const hour of [0, 11, 12, 13, 23]) {
      const written = Date.UTC(2030, 4, 1, hour, 30) / 1000;
      const market = Array.from({ length: 5 }, () => recordOf(put, { terms: { expiry: usualEnd(written) } }));
      for (const now of [written, written + USUAL_OFFER_HOURS * 3_600]) {
        const [plan] = plansFor(market, { kind: 'put', satoshis: wish.satoshis }, now + wish.seconds, token);
        expect(plan.swap.satoshis).toBe(5_000_000n);
      }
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

  it('has no room for offers too small to cover the amount', () => {
    // Eight of these cover it exactly.
    const [enough, less] = [1_000_000n, 999_999n];
    const eight = (satoshis: bigint, premium: number) =>
      Array.from({ length: MAX_AT_ONCE }, () => offer(size(satoshis), premium));
    const fair = eight(enough, 10_000);
    expect(plan([...eight(enough, 9_000), ...fair], 8_000_000n)[0].premium).toBe(72_000n);
    expect(plan([...eight(less, 9_000), ...fair], 8_000_000n)[0].offers).toEqual(fair);
    // A larger one that is a little dearer only comes in where it is needed for that.
    const large = offer(size(2_000_000n), 20_000);
    expect(plan([large, ...eight(enough, 9_000)], 8_000_000n)[0].offers).not.toContain(large);
    expect(plan([large, ...eight(less, 9_000)], 8_000_000n)[0].offers).toContain(large);
    // Without anything larger they are better than nothing, the largest first.
    const small = [offer(size(300_000n), 3_000), offer(size(400_000n), 4_000), offer(size(500_000n), 5_000)];
    expect(plan([...small, ...eight(100_000n, 900)], 8_000_000n)[0].offers.slice(0, 3)).toEqual([
      small[2],
      small[1],
      small[0],
    ]);
  });

  it('fills up what is left with small offers', () => {
    const market = [offer(size(4_000_000n), 40_000), offer(size(100_000n), 1_050), offer(size(400_000n), 4_400)];
    expect(plan(market, 4_600_000n)[0]).toMatchObject({ offers: market, premium: 45_450n });
  });

  it('takes a dearer offer only where it adds enough', () => {
    // Twice the BCH may cost the root of two as much each: 1 and 1.8284 together.
    const [cheap, dear, dearer] = [10_000, 18_284, 18_285].map((premium) => offer(size(1_000_000n), premium));
    expect(plan([dear, cheap], 5_000_000n)[0].offers).toEqual([cheap, dear]);
    expect(plan([dearer, cheap], 5_000_000n)[0].offers).toEqual([cheap]);
    // Once the cheap one is gone, it stands there with its own price.
    expect(plan([dearer], 5_000_000n)[0].premium).toBe(18_285n);
  });

  it('covers more rather than saving next to nothing', () => {
    const [small, whole] = [offer(size(1_000_000n), 9_900), offer(size(5_000_000n), 50_000)];
    expect(plan([small, whole], 5_000_000n)[0].offers).toEqual([whole]);
    expect(plan([small, whole], 6_000_000n)[0].offers).toEqual([small, whole]);
  });

  it('cannot be spoiled by a few odd offers', () => {
    const fair = Array.from({ length: 5 }, () => offer(size(1_000_000n), 17_800));
    const tiny = Array.from({ length: 9 }, () => offer(size(50_000n), 546));
    const bargain = offer(size(100_000n), 546);
    const [dear, large] = [offer(size(1_000_000n), 90_000), offer(size(90_000_000n), 25_000_000)];
    const market = [...tiny, bargain, dear, large, ...fair];
    // Exactly the fair ones for the amount they cover, and for one they do not.
    for (const satoshis of [5_000_000n, 100_000_000n]) {
      const [{ offers, premium }] = plan(market, satoshis);
      expect(offers.slice(0, 5)).toEqual(fair);
      expect(premium).toBeLessThanOrEqual(BigInt(5 * 17_800 + 3 * 546));
    }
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
    const market = [offer(size(1_000_000n), 10_000, EXPIRY), offer(size(1_000_000n), 12_000, EXPIRY + 60)];
    expect(plan(market, 2_000_000n, EXPIRY)[0]).toMatchObject({ expiry: EXPIRY, premium: 22_000n });
    expect(plan(market, 2_000_000n, EXPIRY + 1)[0]).toMatchObject({ expiry: EXPIRY + 60, premium: 12_000n });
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

  it('starts from an amount and whole days, and from nothing else', () => {
    expect(readWish('0.05', ' 7 ')).toEqual({ satoshis: 5_000_000n, seconds: 7 * 86_400 });
    expect(readWish('0.05', '0')).toEqual({ satoshis: 5_000_000n, seconds: 0 });
    for (const days of ['', '1.5', '7d', '-3', '1e2']) expect(readWish('0.05', days).problem).toMatch(/whole number of days/);
    for (const amount of ['', '0', 'abc']) expect(readWish(amount, '7').problem).toMatch(/how much BCH/);
    expect(plan([offer(size(1_000_000n), 10_000)], readWish('0.05', '1.5').satoshis)).toEqual([]);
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
      `Yours until ${timeText(EXPIRY)}. If it is worth something then, a bot normally pays you out within about half a day. To be certain, use it before.`,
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
