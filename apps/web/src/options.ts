import type { OptionRecord } from './api';
import type { Assets, DollarToken } from './core/core';

/**
 * The numbers and sentences of the options page. BCH amounts are in satoshis and dollar amounts in the smallest unit
 * of the token. The contract never sees a price; where one appears here, it only informs.
 */

export const BCH_DECIMALS = 8;
const SATOSHIS_PER_BCH = 10n ** 8n;
/** The satoshis the contract wants on a coin that carries dollars: paid by a holder, and locked by a writer. */
const PAID_TOKEN_SATOSHIS = '1000';
const LOCKED_TOKEN_SATOSHIS = '2000';

const MIN_SATOSHIS = 10_000n;
const MIN_PREMIUM = 546n;
export const MAX_LOTS = 20;
/** Options in one purchase, use or cancellation. More of them do not fit in one message to a phone wallet. */
export const MAX_AT_ONCE = 8;
const MAX_DAYS = 365;
const HOUR = 3_600;
const DAY = 24 * HOUR;

/** What changes hands when an option is used. A put is the right to sell BCH, a call the right to buy it. */
export interface Swap {
  kind: 'call' | 'put';
  satoshis: bigint;
  dollars: bigint;
}

/** What a writer typed. */
export interface OptionForm {
  kind: Swap['kind'];
  /** BCH in one option. */
  size: string;
  /** Dollars for one whole BCH. */
  strike: string;
  /** BCH a buyer pays for one option. */
  premium: string;
  offerHours: string;
  /** Day and time of the end, as a `datetime-local` field has it. */
  end: string;
  lots: string;
}

/** What it says, or why it is not an offer yet. */
export type ReadForm =
  | { swap: Swap; premium: bigint; offerEnd: number; expiry: number; lots: number; problem?: undefined }
  | { problem: string };

/** Reads `12.5` as a number of smallest units. `null` when the text is no such amount. */
export function parseAmount(text: string, decimals: number): bigint | null {
  const match = /^(\d+)(?:[.,](\d*))?$/.exec(text.trim());
  const fraction = match?.[2] ?? '';
  if (!match || fraction.length > decimals) return null;
  return BigInt(match[1] + fraction.padEnd(decimals, '0'));
}

export function formatAmount(amount: bigint, decimals: number, leastDecimals = 0): string {
  const digits = amount.toString().padStart(decimals + 1, '0');
  const point = digits.length - decimals;
  const whole = digits.slice(0, point).replace(/\B(?=(\d{3})+$)/g, ',');
  const fraction = digits.slice(point).replace(/0+$/, '').padEnd(leastDecimals, '0');
  return fraction ? `${whole}.${fraction}` : whole;
}

export const bchText = (satoshis: bigint): string => `${formatAmount(satoshis, BCH_DECIMALS)} BCH`;

export const dollarText = (dollars: bigint, token: DollarToken): string =>
  `${formatAmount(dollars, token.decimals, 2)} ${token.symbol}`;

export const timeText = (seconds: number): string =>
  new Date(seconds * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });

/** 12:00 UTC so many days from today. Offers that end at the same time can be bought together. */
export const usualEnd = (now: number, days: number): number => (Math.floor(now / DAY) + days) * DAY + DAY / 2;

/** What a `datetime-local` field shows for this moment. */
export function timeField(seconds: number): string {
  const offset = new Date(seconds * 1000).getTimezoneOffset() * 60;
  return new Date((seconds - offset) * 1000).toISOString().slice(0, 16);
}

/** Dollars for this much BCH at a price for one whole BCH, both in smallest units. */
export const dollarsAt = (satoshis: bigint, price: bigint): bigint =>
  (satoshis * price + SATOSHIS_PER_BCH / 2n) / SATOSHIS_PER_BCH;

export function readForm(form: OptionForm, token: DollarToken, now: number): ReadForm {
  const [satoshis, premium] = [form.size, form.premium].map((text) => parseAmount(text, BCH_DECIMALS));
  const price = parseAmount(form.strike, token.decimals);
  const [hours, lots] = [form.offerHours, form.lots].map((text) => Number(parseAmount(text, 0) ?? 0n));
  const [offerEnd, expiry] = [now + hours * HOUR, Math.floor(new Date(form.end).getTime() / 1000)];
  if (satoshis === null || satoshis < MIN_SATOSHIS) return { problem: `An option is for at least ${bchText(MIN_SATOSHIS)}.` };
  if (price === null) return { problem: `Enter the price of one BCH in ${token.symbol}.` };
  const dollars = dollarsAt(satoshis, price);
  if (dollars === 0n) return { problem: 'The price is too low for this amount.' };
  if (premium === null || premium < MIN_PREMIUM) return { problem: `The premium is at least ${bchText(MIN_PREMIUM)}.` };
  if (hours < 1) return { problem: 'The offer stays open for at least 1 hour.' };
  if (Number.isNaN(expiry)) return { problem: 'Enter the day and the time of the end.' };
  if (expiry < offerEnd + 2 * HOUR) return { problem: 'The option has to run for at least 2 hours after the offer ends.' };
  if (expiry > now + MAX_DAYS * DAY) return { problem: `An option runs for at most ${MAX_DAYS} days.` };
  if (lots < 1 || lots > MAX_LOTS) return { problem: `Write 1 to ${MAX_LOTS} options at once.` };
  return { swap: { kind: form.kind, satoshis, dollars }, premium, offerEnd, expiry, lots };
}

/** What the writer locks, and what a holder pays for it. */
export function assetsOf({ kind, satoshis, dollars }: Swap, token: DollarToken): { collateral: Assets; strike: Assets } {
  const coins = { satoshis: satoshis.toString() };
  const tokens = { category: token.category, amount: dollars.toString() };
  return kind === 'call'
    ? { collateral: coins, strike: { satoshis: PAID_TOKEN_SATOSHIS, token: tokens } }
    : { collateral: { satoshis: LOCKED_TOKEN_SATOSHIS, token: tokens }, strike: coins };
}

/** Read from the coin and the terms the transaction is built from. `null` when it is about another token. */
export function swapOf({ coin, terms }: OptionRecord, token: DollarToken): Swap | null {
  const kind = coin.token ? 'put' : 'call';
  const [coins, dollars] = coin.token ? [terms.strike, coin.token] : [coin, terms.strike.token];
  if (dollars?.category !== token.category || (coin.token && terms.strike.token)) return null;
  return { kind, satoshis: BigInt(coins.satoshis), dollars: BigInt(dollars.amount) };
}

/** So many equal options together. */
export const timesOf = (swap: Swap, count: number): Swap => ({
  ...swap,
  satoshis: swap.satoshis * BigInt(count),
  dollars: swap.dollars * BigInt(count),
});

/** Dollars for one whole BCH. */
export const strikePrice = ({ satoshis, dollars }: Swap, token: DollarToken): number =>
  Number(dollars) / 10 ** token.decimals / (Number(satoshis) / 1e8);

/** `sell 0.01 BCH for 3.80 TEST-USD`, as the holder sees it. */
export function rightText({ kind, satoshis, dollars }: Swap, token: DollarToken): string {
  return `${kind === 'put' ? 'sell' : 'buy'} ${bchText(satoshis)} for ${dollarText(dollars, token)}`;
}

/** What the writer has locked, and what they get for it when the holder uses the option. */
export function sidesText({ kind, satoshis, dollars }: Swap, token: DollarToken): { locked: string; paid: string } {
  const [coins, tokens] = [bchText(satoshis), dollarText(dollars, token)];
  return kind === 'put' ? { locked: tokens, paid: coins } : { locked: coins, paid: tokens };
}

/** Dollars sit on a coin with a little BCH of its own, which goes where they go. A writer locks it, */
export const carrierText = `The dollars of each option sit on ${bchText(BigInt(LOCKED_TOKEN_SATOSHIS))} of yours, which go where the dollars go.`;

/** and a holder pays it besides the price. */
const besides = ({ kind }: Swap, count: number): string => {
  const satoshis = BigInt(PAID_TOKEN_SATOSHIS) * BigInt(count);
  return kind === 'put' ? '' : ` The dollars need ${bchText(satoshis)} to sit on, which you pay as well.`;
};

/** What the wallet shows before the holder of a right signs for it. */
export const buyPrompt = ({ premium, swap, expiry }: Plan, token: DollarToken): string =>
  `Pay ${bchText(premium)} for the right to ${rightText(swap, token)} until ${timeText(expiry)}.`;

export const usePrompt = (one: Swap, count: number, token: DollarToken): string =>
  `Use ${count === 1 ? 'your option' : `${count} options`}: ${rightText(timesOf(one, count), token)}.${besides(one, count)}`;

/** How much better than the market the holder does by using the option at this price of one BCH, in dollars. */
export function gainAt({ kind, satoshis, dollars }: Swap, token: DollarToken, price: number): number {
  const difference = Number(dollars) / 10 ** token.decimals - (Number(satoshis) / 1e8) * price;
  return kind === 'put' ? difference : -difference;
}

/** The cumulative normal distribution (Abramowitz and Stegun 26.2.17). */
function normal(x: number): number {
  const t = 1 / (1 + 0.2316419 * Math.abs(x));
  const series = [1.330274429, -1.821255978, 1.781477937, -0.356563782, 0.31938153];
  const tail = series.reduce((sum, factor) => (sum + factor) * t, 0) * (Math.exp((-x * x) / 2) / Math.sqrt(2 * Math.PI));
  return x > 0 ? 1 - tail : tail;
}

/**
 * About what a right is worth, as a part of the BCH it is for, when BCH moves by 70% a year (Black and Scholes, no
 * interest). `level` is its price as a part of the market's. Only the premium that a writer starts from.
 */
export function fairShare(kind: Swap['kind'], level: number, seconds: number): number {
  const spread = 0.7 * Math.sqrt(seconds / (365 * DAY));
  const upper = -Math.log(level) / spread + spread / 2;
  const call = normal(upper) - level * normal(upper - spread);
  return kind === 'call' ? call : call + level - 1;
}

/** The premium a writer starts from. Empty while something to work it out from is missing. */
export function usualPremium(
  { kind, size, strike, end }: Pick<OptionForm, 'kind' | 'size' | 'strike' | 'end'>,
  price: number | null,
  now: number,
): string {
  const [satoshis, cents] = [parseAmount(size, BCH_DECIMALS), parseAmount(strike, 2)];
  const seconds = new Date(end).getTime() / 1000 - now;
  if (price === null || !satoshis || !cents || !(seconds > 0)) return '';
  const share = fairShare(kind, Number(cents) / 100 / price, seconds);
  const hundreds = BigInt(Math.round((Number(satoshis) * share) / 100));
  return formatAmount(hundreds * 100n > MIN_PREMIUM ? hundreds * 100n : MIN_PREMIUM, BCH_DECIMALS);
}

/** What a buyer gets for one signature: the cheapest offers at one price of BCH that fit in the amount. */
export interface Plan {
  /** Dollars for one whole BCH. */
  price: number;
  offers: OptionRecord[];
  /** All of them together, and what they cost. */
  swap: Swap;
  premium: bigint;
  /** When the first of them ends. */
  expiry: number;
}

/** One plan for every price at which something is on offer that ends at `notBefore` or later. */
export function plansFor(
  market: OptionRecord[],
  { kind, satoshis }: Pick<Swap, 'kind' | 'satoshis'>,
  notBefore: number,
  token: DollarToken,
): Plan[] {
  const levels = new Map<string, Array<{ offer: OptionRecord; swap: Swap; premium: bigint }>>();
  for (const offer of market) {
    const swap = swapOf(offer, token);
    if (swap?.kind !== kind || offer.terms.expiry < notBefore || swap.satoshis > satoshis) continue;
    const level = strikePrice(swap, token).toFixed(2);
    levels.set(level, [...(levels.get(level) ?? []), { offer, swap, premium: BigInt(offer.terms.premiumSatoshis) }]);
  }
  const plans = [...levels].map(([level, found]) => {
    // Cheapest first for the same BCH, then the one that runs longer, then the larger one.
    found.sort((a, b) => {
      const [costA, costB] = [a.premium * b.swap.satoshis, b.premium * a.swap.satoshis];
      if (costA !== costB) return costA < costB ? -1 : 1;
      return b.offer.terms.expiry - a.offer.terms.expiry || Number(b.swap.satoshis - a.swap.satoshis);
    });
    const plan: Plan = { price: Number(level), offers: [], swap: { kind, satoshis: 0n, dollars: 0n }, premium: 0n, expiry: Infinity };
    for (const { offer, swap, premium } of found) {
      if (plan.offers.length === MAX_AT_ONCE || plan.swap.satoshis + swap.satoshis > satoshis) continue;
      plan.offers.push(offer);
      plan.swap.satoshis += swap.satoshis;
      plan.swap.dollars += swap.dollars;
      plan.premium += premium;
      plan.expiry = Math.min(plan.expiry, offer.terms.expiry);
    }
    return plan;
  });
  // What helps soonest comes first.
  return plans.sort((a, b) => (kind === 'put' ? b.price - a.price : a.price - b.price));
}

/** Why there is no plan. */
export function noPlanText(market: OptionRecord[], kind: Swap['kind'], token: DollarToken): string {
  const offers = market.filter((offer) => swapOf(offer, token)?.kind === kind);
  if (offers.length === 0) return 'Nothing is on offer. You can write an option yourself.';
  const sizes = offers.map((offer) => Number(swapOf(offer, token)?.satoshis));
  const latest = Math.max(...offers.map(({ terms }) => terms.expiry));
  return `Nothing fits. The smallest one on offer is for ${bchText(BigInt(Math.min(...sizes)))}, and the last one ends ${timeText(latest)}.`;
}

/** Whether anything can still happen to an option. */
export const isLive = ({ status }: OptionRecord): boolean => status === 'open' || status === 'bought';

/** Equal options of one person, which one signature can use or take back together. */
export interface Group {
  options: OptionRecord[];
  isHolder: boolean;
  /** One of them. */
  swap: Swap;
}

/** The options that one of the keys wrote or bought. */
export function groupsOf(options: OptionRecord[], keys: string[], token: DollarToken): Group[] {
  const groups = new Map<string, Group>();
  for (const option of options) {
    const swap = swapOf(option, token);
    if (!swap) continue;
    const { status, holderPubkey, terms } = option;
    const isHolder = holderPubkey !== undefined && keys.includes(holderPubkey);
    // A holder may have bought equal rights from several writers, at several premiums.
    const same = isHolder ? [holderPubkey, terms.expiry] : [terms];
    const name = JSON.stringify([status, swap.kind, `${swap.satoshis}`, `${swap.dollars}`, ...same]);
    const group = groups.get(name) ?? { options: [], isHolder, swap };
    group.options.push(option);
    groups.set(name, group);
  }
  return [...groups.values()];
}

export const STATUS: Record<OptionRecord['status'], string> = {
  open: 'on offer',
  bought: 'running',
  exercised: 'used',
  settled: 'paid out',
  expired: 'not used',
  refunded: 'not sold',
  cancelled: 'taken back',
  dropped: 'not on the chain',
};

/** Where a group of options stands, for the one who wrote or bought them. */
export function groupText({ options, isHolder, swap: one }: Group, token: DollarToken, now: number): string {
  const swap = timesOf(one, options.length);
  return (isHolder ? holderText : writerText)(options, swap, token, now);
}

function writerText(options: OptionRecord[], swap: Swap, token: DollarToken, now: number): string {
  const [{ status, terms }] = options;
  const { locked, paid } = sidesText(swap, token);
  const premium = bchText(BigInt(terms.premiumSatoshis) * BigInt(options.length));
  const comesBack = `Your ${locked} come back by themselves, usually within a few hours.`;
  switch (status) {
    case 'open':
      return now < terms.offerEnd
        ? `On offer until ${timeText(terms.offerEnd)}, for ${premium}, which you get at once when somebody buys.`
        : `Nobody bought it. ${comesBack}`;
    case 'bought':
      return now < terms.expiry
        ? `Sold, and the ${premium} are yours. Until ${timeText(terms.expiry)} the buyer may take your ${locked} and pay you ${paid}.`
        : `The time is over. For about half a day somebody may still take your ${locked} and pay you ${paid}. Otherwise they come back by themselves.`;
    case 'exercised':
    case 'settled':
      return `Used: you got ${paid} for your ${locked}.`;
    case 'expired':
      return `Nobody used it. Your ${locked} are back, and you keep the ${premium}.`;
    case 'refunded':
      return `Nobody bought it. Your ${locked} are back.`;
    case 'cancelled':
      return `You took it back, with your ${locked}.`;
    case 'dropped':
      return 'The network does not show this offer, so nothing is locked. If it turns up after all, it is on offer again.';
  }
}

function holderText(options: OptionRecord[], swap: Swap, token: DollarToken, now: number): string {
  const [{ status, terms }] = options;
  switch (status) {
    case 'bought':
      return now < terms.expiry
        ? `Yours until ${timeText(terms.expiry)}. If it is worth something then, a bot pays you out within about half a day.`
        : 'The time is over. If it is worth something, a bot pays you out within about half a day. Until then you can still use it yourself.';
    case 'exercised':
      return `You used it: ${rightText(swap, token)}.`;
    case 'settled': {
      const paid = options.reduce((sum, { payout }) => sum + BigInt(payout?.token?.amount ?? payout?.satoshis ?? 0), 0n);
      return `Paid out at the end: you got ${swap.kind === 'put' ? dollarText(paid, token) : bchText(paid)}.`;
    }
    default:
      return 'Nobody used it in time. The premium was the whole cost.';
  }
}
