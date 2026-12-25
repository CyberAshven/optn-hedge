import fs from 'node:fs';
import { describe, expect, it } from 'vitest';
import { startCore, type OptionCoin } from './core/core';
import {
  agoText,
  bestPremium,
  hedgePriceText,
  hedgeRows,
  optionPriceText,
  optionRows,
  readBuyWish,
  readHedgeWish,
  scaleFor,
  spreadText,
  waitingText,
  wholeNumber,
} from './market';
import { readLink } from './tabs';
import type { HedgeMarket, MarketSummary, OptionMarket, OraclePriceTick } from './types';

const DAY = 86_400;
const NOW = 1_800_000_000;
const none = { sell: null, buy: null, spread: null, middle: null };
const week: HedgeMarket = {
  seriesId: 'USD-HEDGE-7D',
  unitCode: 'USD',
  days: 7,
  sell: { price: 398.2, satoshis: '7500000', premiumBps: 45, place: 'auction' },
  buy: { price: 399.21, satoshis: '100000000', premiumBps: 20, place: 'offers' },
  spread: 1.01,
  middle: 398.705,
  last: { premiumBps: -5, atMs: 7 },
};
const friday: OptionMarket = {
  category: 'ab',
  day: 1_800_057_600,
  sell: { price: 380.5, satoshis: '1000000', premiumBps: 100, strike: 384.31, expiry: NOW + 3 * DAY },
  buy: { price: 420, satoshis: '900000000', premiumBps: 100, strike: 415, expiry: NOW + DAY / 2 },
  spread: 39.5,
  middle: 400.25,
  last: { kind: 'put', price: 380, atMs: 7 },
};
const market = (change: Partial<MarketSummary>): MarketSummary => ({
  network: 'chipnet',
  asOfMs: NOW * 1000,
  oracle: { price: 400, atMs: 0 },
  chainlink: null,
  hedges: [],
  options: [],
  ...change,
});

describe('the rows of the market', () => {
  it('lead to a form for the same contract', () => {
    const [{ sell, buy, ...row }] = hedgeRows(market({ hedges: [week] }));
    expect(row).toEqual({
      key: 'USD-HEDGE-7D',
      label: '7 days',
      short: '7 days',
      spread: 1.01,
      middle: 398.705,
      last: { text: '-0.05% premium', atMs: 7 },
    });
    // Whoever sells BCH takes the short side. 0.075 BCH at 400 dollars are 3 lots, which is all there is.
    const [first, second] = [sell, buy].map((cell) => readLink(cell?.link ?? ''));
    expect([sell?.price, sell?.satoshis, first.tab]).toEqual([398.2, 7_500_000n, 'auction']);
    expect(readHedgeWish(first.wish)).toEqual({ tenor: '7D', side: 'short', lots: 3, premiumBps: 45 });
    expect(second.tab).toBe('offers');
    expect(readHedgeWish(second.wish)).toEqual({ tenor: '7D', side: 'long', lots: 10, premiumBps: 20 });
  });

  it('are in dollars, and a side that nobody offers is empty', () => {
    const day = { ...week, ...none, days: 1, last: undefined };
    const rows = hedgeRows(market({ oracle: null, hedges: [day, { ...week, unitCode: 'EUR' }] }));
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ label: '1 day', sell: null, buy: null, last: null });
    expect(optionRows(market({}))).toEqual([]);
  });

  it('lead to the option whose price was clicked, while it runs long enough', () => {
    const [{ sell, buy, ...row }] = optionRows(market({ options: [friday] }));
    expect(row).toMatchObject({ label: '16 January 2027', short: '16 Jan', last: { text: '380.00 to sell', atMs: 7 } });
    const [first, second] = [sell, buy].map((cell) => readLink(cell?.link ?? ''));
    expect([first.tab, second.tab]).toEqual(['options', 'options']);
    // Three days from now, but the form opens a little later.
    expect(readBuyWish(first.wish)).toEqual({ kind: 'put', amount: '0.01', days: '2', strike: 384.31 });
    expect(readBuyWish(second.wish)).toEqual({ kind: 'call', amount: '0.05', days: '0', strike: 415 });
  });
});

describe('a form', () => {
  it('starts as usual without a link', () => {
    const empty = new URLSearchParams();
    expect(readBuyWish(empty)).toEqual({ kind: 'put', amount: '0.05', days: '7', strike: null });
    expect(readHedgeWish(empty)).toEqual({ tenor: '7D', side: 'short', lots: 1, premiumBps: null });
  });

  it('starts as usual where a link says nothing useful', () => {
    const odd = new URLSearchParams('kind=both&strike=x&tenor=8D&side=up&lots=1.5&premium=lots');
    expect(readBuyWish(odd)).toMatchObject({ kind: 'put', strike: null });
    expect(readHedgeWish(odd)).toEqual({ tenor: '7D', side: 'short', lots: 1, premiumBps: null });
    expect(readHedgeWish(new URLSearchParams('lots=-3&premium=-25'))).toMatchObject({ lots: 1, premiumBps: -25 });
    expect(readHedgeWish(new URLSearchParams('premium=0')).premiumBps).toBe(0);
  });

  it('takes whole numbers only, and lets somebody begin with the minus sign', () => {
    expect(['0', '25', '-25', '025'].map(wholeNumber)).toEqual([0, 25, -25, 25]);
    expect(['', '-', '2.5', '1e3', ' 1', 'x', '1234567890'].map(wholeNumber)).toEqual(Array(7).fill(null));
  });
});

describe('the price of an order', () => {
  const levels = (...pairs: Array<[number, number]>) => pairs.map(([premiumBps, lots]) => ({ premiumBps, lots }));

  it('starts with the best one of the other side', () => {
    // The short side pays the premium, so it wants the lowest one. The long side receives it.
    expect(bestPremium('short', levels([30, 4], [25, 5]))).toBe(25);
    expect(bestPremium('long', levels([-25, 5], [-40, 1]))).toBe(-25);
    expect(bestPremium('short', levels([0, 1]))).toBe(0);
    expect(bestPremium('long', [])).toBeNull();
  });

  it('says when nobody offers it, and when there is less than somebody wants', () => {
    const [asks, bids] = [levels([25, 5], [30, 4]), levels([-25, 5], [-30, 4])];
    const short = (premium: number, lots: number) => waitingText('short', lots, premium, asks);
    const long = (premium: number, lots: number) => waitingText('long', lots, premium, bids);
    for (const [ask, beyond] of [[short, 1], [long, -1]] as const) {
      expect(ask(24 * beyond, 1)).toContain('Nobody offers this price');
      expect(ask(25 * beyond, 5)).toBeNull();
      expect(ask(25 * beyond, 6)).toContain('Only 5 of 6 lots');
      expect(ask(29 * beyond, 6)).toContain('Only 5 of 6 lots');
      expect(ask(30 * beyond, 9)).toBeNull();
      expect(ask(30 * beyond, 10)).toContain('Only 9 of 10 lots');
    }
    expect(waitingText('short', 1, 500, [])).toContain('Nobody offers this price');
  });
});

describe('the picture', () => {
  it('has room around the prices and round numbers beside it', () => {
    const { low, high, ticks } = scaleFor([182.55, 159.26, 203.36]);
    expect(ticks).toEqual([160, 170, 180, 190, 200, 210]);
    expect([low, high].map(Math.round)).toEqual([152, 210]);
  });

  it('does not blow up a small difference', () => {
    const { low, high, ticks } = scaleFor([400]);
    expect([low, high]).toEqual([399.2, 400.8]);
    expect(ticks.map((tick) => tick.toFixed(1))).toEqual(['399.5', '400.0', '400.5']);
  });
});

describe('the numbers beside the prices', () => {
  it('say how far apart the two sides are', () => {
    expect(spreadText({ spread: 1.01, middle: 398.705 })).toBe('1.01 (0.3%)');
    expect(spreadText({ spread: 0, middle: 400 })).toBe('0.00 (0.0%)');
    expect(spreadText({ spread: -0.01, middle: 400 })).toBe('They meet');
    expect(spreadText(none)).toBe('—');
  });

  it('say how old something is', () => {
    const [minute, hour] = [60_000, 3_600_000];
    const ages = [0, minute - 1, minute, hour - 1, hour, 48 * hour - 1, 48 * hour];
    expect(ages.map(agoText)).toEqual(['just now', 'just now', '1 min ago', '59 min ago', '1 h ago', '47 h ago', '2 days ago']);
  });

});

describe('the price in a form', () => {
  const core = startCore(fs.readFileSync(new URL('./core/optn.wasm', import.meta.url)));

  it('is the one of the market page', async () => {
    const tick = { priceValue: 40_000, attestationScaling: 100 } as OraclePriceTick;
    const ask = await core.then((loaded) => hedgePriceText.bind(null, loaded, tick));
    expect([ask('sell', 45), ask('buy', 20), ask('buy', 0)]).toEqual(['398.20', '399.21', '400.00']);
    // Somebody may type anything.
    expect([ask('buy', -10_000), ask('sell', 1e12), ask('sell', 0.5)]).toEqual([null, null, null]);
  });

  it('counts the premiums of all options in it', async () => {
    const loaded = await core;
    const [category, token] = ['ab'.repeat(32), { category: '', symbol: '', name: '', decimals: 2 }];
    const put = (premiumSatoshis: string, amount = '162'): OptionCoin => ({
      terms: { writerPubkey: '', premiumSatoshis, offerEnd: 1, expiry: 2, strike: { satoshis: '1000000' } },
      coin: { txid: '', vout: 0, satoshis: '2000', token: { category, amount } },
    });
    expect(optionPriceText(loaded, [put('17170')], token)).toBe('159.26');
    expect(optionPriceText(loaded, [put('10000'), put('30000')], token)).toBe('158.82');
    expect(optionPriceText(loaded, [], token)).toBe(null);
    expect(optionPriceText(loaded, [put('1', 'many')], token)).toBe(null);
  });
});
