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
const MAX_DAYS = 365;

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
  days: string;
  lots: string;
}

/** What it says, or why it is not an offer yet. */
export type ReadForm =
  | { swap: Swap; premium: bigint; offerSeconds: number; holdSeconds: number; lots: number; problem?: undefined }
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

/** Dollars for this much BCH at a price for one whole BCH, both in smallest units. */
export const dollarsAt = (satoshis: bigint, price: bigint): bigint =>
  (satoshis * price + SATOSHIS_PER_BCH / 2n) / SATOSHIS_PER_BCH;

export function readForm(form: OptionForm, token: DollarToken): ReadForm {
  const [satoshis, premium] = [form.size, form.premium].map((text) => parseAmount(text, BCH_DECIMALS));
  const price = parseAmount(form.strike, token.decimals);
  const [hours, days, lots] = [form.offerHours, form.days, form.lots].map((text) => Number(parseAmount(text, 0) ?? 0n));
  if (satoshis === null || satoshis < MIN_SATOSHIS) return { problem: `An option is for at least ${bchText(MIN_SATOSHIS)}.` };
  if (price === null) return { problem: `Enter the price of one BCH in ${token.symbol}.` };
  const dollars = dollarsAt(satoshis, price);
  if (dollars === 0n) return { problem: 'The price is too low for this amount.' };
  if (premium === null || premium < MIN_PREMIUM) return { problem: `The premium is at least ${bchText(MIN_PREMIUM)}.` };
  if (hours < 1) return { problem: 'The offer stays open for at least 1 hour.' };
  if (days < 1 || days > MAX_DAYS) return { problem: `An option runs for 1 to ${MAX_DAYS} days.` };
  if (days * 24 < hours + 2) return { problem: 'The option has to run for at least 2 hours after the offer ends.' };
  if (lots < 1 || lots > MAX_LOTS) return { problem: `Write 1 to ${MAX_LOTS} options at once.` };
  return { swap: { kind: form.kind, satoshis, dollars }, premium, offerSeconds: hours * 3_600, holdSeconds: days * 86_400, lots };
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

/** Dollars sit on a coin with a little BCH of its own, which goes where they go. */
export const carrierText = ({ kind }: Swap): string =>
  kind === 'put'
    ? `The dollars of each option sit on ${bchText(BigInt(LOCKED_TOKEN_SATOSHIS))} of yours, which go where the dollars go.`
    : `The dollars need ${bchText(BigInt(PAID_TOKEN_SATOSHIS))} to sit on, which you pay as well.`;

/** What a holder pays besides the price: only dollars need something to sit on. */
const besides = (swap: Swap): string => (swap.kind === 'call' ? ` ${carrierText(swap)}` : '');

/** What a buyer has to know before they pay. */
export const BUYER_DUTY = 'Nobody uses it for you. If you do nothing until then, the right and the premium are gone.';

/** What the wallet shows before the holder of a right signs for it. */
export const buyPrompt = ({ premiumSatoshis, expiry }: OptionRecord['terms'], swap: Swap, token: DollarToken): string =>
  `Pay ${bchText(BigInt(premiumSatoshis))} for the right to ${rightText(swap, token)} until ${timeText(expiry)}. ${BUYER_DUTY}`;

export const usePrompt = (swap: Swap, token: DollarToken): string =>
  `Use your option: ${rightText(swap, token)}.${besides(swap)}`;

/** How much better than the market the holder does by using the option at this price of one BCH, in dollars. */
export function gainAt({ kind, satoshis, dollars }: Swap, token: DollarToken, price: number): number {
  const difference = Number(dollars) / 10 ** token.decimals - (Number(satoshis) / 1e8) * price;
  return kind === 'put' ? difference : -difference;
}

/** Where an option stands, for the one who wrote it. */
export function writerText(option: OptionRecord, swap: Swap, token: DollarToken, now: number): string {
  const { offerEnd, expiry, premiumSatoshis } = option.terms;
  const { locked, paid } = sidesText(swap, token);
  const premium = bchText(BigInt(premiumSatoshis));
  const comesBack = `Your ${locked} come back by themselves, usually within a few hours.`;
  switch (option.status) {
    case 'open':
      return now < offerEnd
        ? `On offer until ${timeText(offerEnd)}. When somebody buys it, you get ${premium} at once.`
        : `Nobody bought it. ${comesBack}`;
    case 'bought':
      return now < expiry
        ? `Sold, and the ${premium} are yours. Until ${timeText(expiry)} the buyer may take your ${locked} and pay you ${paid}.`
        : `The time is over, but until your ${locked} are back the buyer can still take them and pay you ${paid}. ${comesBack}`;
    case 'exercised':
      return `The buyer used it: you got ${paid} for your ${locked}.`;
    case 'expired':
      return `The buyer did not use it. Your ${locked} are back, and you keep the ${premium}.`;
    case 'refunded':
      return `Nobody bought it. Your ${locked} are back.`;
    case 'cancelled':
      return `You took it back, with your ${locked}.`;
    case 'dropped':
      return 'The network does not show this offer, so nothing is locked. If it turns up after all, it is on offer again.';
  }
}

/** Where an option stands, for the one who bought it. */
export function holderText(option: OptionRecord, swap: Swap, token: DollarToken, now: number): string {
  const { expiry } = option.terms;
  const right = rightText(swap, token);
  switch (option.status) {
    case 'bought':
      return now < expiry
        ? `You may ${right} until ${timeText(expiry)}. Nobody does it for you, and afterwards the right is gone.${besides(swap)}`
        : `The time is over. It can still work until the writer has the coins back, which can happen at any moment.`;
    case 'exercised':
      return `You used it: ${right}.`;
    default:
      return 'You did not use it in time. The premium was the whole cost.';
  }
}
