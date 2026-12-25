import type { Core, Deal, DollarToken, OptionCoin } from './core/core';
import { BCH_DECIMALS, USUAL_DAYS, formatAmount } from './options';
import { LOT_CURRENCY_UNITS, TENORS, formatPremium } from './products';
import { linkTo } from './tabs';
import type { ContractSide, HedgeQuote, MarketSummary, OptionQuote, OraclePriceTick, SeriesBookLevel } from './types';

/**
 * The prices of the order book as the market page shows them. The server works them out of the offers (`docs/market.md`).
 * Here they become rows, a scale, and links to the forms that trade them.
 */

const HOUR = 3_600;
const DAY = 24 * HOUR;
/** What a link asks for, if so much is on offer. */
const USUAL_SATOSHIS = 5_000_000n;
const USUAL_LOTS = 10;

/** A price, and the filled-in form that trades it. */
export interface Cell {
  price: number;
  /** So much is on offer at this price or a better one. */
  satoshis: bigint;
  link: string;
}

/** What BCH costs at one end date. */
export interface Row {
  key: string;
  label: string;
  /** The same in fewer letters, for the picture. */
  short: string;
  sell: Cell | null;
  buy: Cell | null;
  spread: number | null;
  middle: number | null;
  last: { text: string; atMs: number } | null;
}

/** The contract with an oracle, in dollars. */
export function hedgeRows({ hedges, oracle }: MarketSummary): Row[] {
  const lotsOf = ({ satoshis }: HedgeQuote): number =>
    Math.round(((Number(satoshis) / 1e8) * (oracle?.price ?? 0)) / LOT_CURRENCY_UNITS);
  return hedges
    .filter(({ unitCode }) => unitCode === 'USD')
    .map(({ seriesId, days, sell, buy, spread, middle, last }) => {
      const cell = (quote: HedgeQuote | null, side: ContractSide): Cell | null =>
        quote && {
          price: quote.price,
          satoshis: BigInt(quote.satoshis),
          link: linkTo(quote.place, {
            tenor: `${days}D`,
            side,
            lots: `${Math.max(1, Math.min(USUAL_LOTS, lotsOf(quote)))}`,
            premium: `${quote.premiumBps}`,
          }),
        };
      const label = days === 1 ? '1 day' : `${days} days`;
      return {
        key: seriesId,
        label,
        short: label,
        sell: cell(sell, 'short'),
        buy: cell(buy, 'long'),
        spread,
        middle,
        last: last ? { text: `${formatPremium(last.premiumBps)} premium`, atMs: last.atMs } : null,
      };
    });
}

/** The contract without an oracle: every day on which options end. */
export function optionRows({ options, asOfMs }: MarketSummary): Row[] {
  const cell = (quote: OptionQuote | null, kind: 'put' | 'call'): Cell | null => {
    if (!quote) return null;
    const satoshis = BigInt(quote.satoshis);
    // An hour less than there is, so that the offer still runs long enough when the form opens.
    const days = Math.floor((quote.expiry - HOUR - asOfMs / 1000) / DAY);
    const amount = satoshis < USUAL_SATOSHIS ? satoshis : USUAL_SATOSHIS;
    const link = linkTo('options', {
      kind,
      amount: formatAmount(amount, BCH_DECIMALS),
      days: `${Math.max(0, days)}`,
      strike: `${quote.strike}`,
    });
    return { price: quote.price, satoshis, link };
  };
  return options.map(({ category, day, sell, buy, spread, middle, last }) => {
    const date = (options: Intl.DateTimeFormatOptions) =>
      new Date(day * 1000).toLocaleDateString('en-GB', { ...options, timeZone: 'UTC' });
    return {
      key: `${category}:${day}`,
      label: date({ day: 'numeric', month: 'long', year: 'numeric' }),
      short: date({ day: 'numeric', month: 'short' }),
      sell: cell(sell, 'put'),
      buy: cell(buy, 'call'),
      spread,
      middle,
      last: last ? { text: `${last.price.toFixed(2)} to ${last.kind === 'put' ? 'sell' : 'buy'}`, atMs: last.atMs } : null,
    };
  });
}

/** What the buying form starts with. The strike is of the offer whose price somebody clicked. */
export function readBuyWish(wish: URLSearchParams): {
  kind: 'put' | 'call';
  amount: string;
  days: string;
  strike: number | null;
} {
  return {
    kind: wish.get('kind') === 'call' ? 'call' : 'put',
    amount: wish.get('amount') ?? formatAmount(USUAL_SATOSHIS, BCH_DECIMALS),
    days: wish.get('days') ?? `${USUAL_DAYS}`,
    strike: Number(wish.get('strike')) || null,
  };
}

/** What somebody typed as a whole number. Nothing while it is none, as with the minus sign alone. */
export const wholeNumber = (text: string): number | null => (/^-?\d{1,9}$/.test(text) ? Number(text) : null);

/** What the forms for a hedge contract start with. */
export interface HedgeWish {
  tenor: string;
  side: ContractSide;
  lots: number;
  /** Nothing if the link names no price. The form starts with the best one of the other side then. */
  premiumBps: number | null;
}

export function readHedgeWish(wish: URLSearchParams): HedgeWish {
  const tenor = wish.get('tenor') ?? '';
  return {
    tenor: TENORS.includes(tenor) ? tenor : '7D',
    side: wish.get('side') === 'long' ? 'long' : 'short',
    lots: Math.max(1, wholeNumber(wish.get('lots') ?? '') ?? 1),
    premiumBps: wholeNumber(wish.get('premium') ?? ''),
  };
}

/** The best premium of the other side: a short side pays it and wants a low one, a long side receives it. */
export function bestPremium(side: ContractSide, theirs: SeriesBookLevel[]): number | null {
  if (theirs.length === 0) return null;
  const premiums = theirs.map(({ premiumBps }) => premiumBps);
  return side === 'short' ? Math.min(...premiums) : Math.max(...premiums);
}

/** What happens to an order for which the other side does not offer enough right now. */
export function waitingText(
  side: ContractSide,
  lots: number,
  premiumBps: number,
  theirs: SeriesBookLevel[],
): string | null {
  const isEnough = (offered: number) => (side === 'short' ? offered <= premiumBps : offered >= premiumBps);
  const offered = theirs.reduce((sum, level) => (isEnough(level.premiumBps) ? sum + level.lots : sum), 0);
  if (offered >= lots) return null;
  if (offered === 0) return 'Nobody offers this price right now, so you would have to wait.';
  return `Only ${offered} of ${lots} lots are on offer at this price right now. You would have to wait for the rest.`;
}

/** `182.09`. Nothing where the core knows no price, or refuses what somebody typed. */
function priceText(ask: () => number | null, unitsPerDollar: number): string | null {
  try {
    const price = ask();
    return price === null ? null : (price / unitsPerDollar).toFixed(2);
  } catch {
    return null;
  }
}

/** What one BCH changes hands for with this premium, in a hedge contract that starts at the price of `tick`. */
export function hedgePriceText(core: Core, tick: OraclePriceTick, deal: Deal, premiumBps: number): string | null {
  return priceText(() => core('hedgePrice', { deal, price: tick.priceValue, premiumBps }), tick.attestationScaling);
}

/** The same for whoever buys these options together and uses them. */
export const optionPriceText = (core: Core, offers: OptionCoin[], token: DollarToken): string | null =>
  priceText(() => core('optionPrice', { offers }), 10 ** token.decimals);

/** The part of the price axis that a picture shows, and the round prices on it. */
export interface Scale {
  low: number;
  high: number;
  ticks: number[];
}

/** Shows all of these prices, with room for a label above and below. */
export function scaleFor(prices: number[]): Scale {
  const [least, most] = [Math.min(...prices), Math.max(...prices)];
  const room = Math.max((most - least) * 0.16, most * 0.002);
  const [low, high] = [least - room, most + room];
  const rough = (high - low) / 6;
  const magnitude = 10 ** Math.floor(Math.log10(rough));
  const step = magnitude * ([1, 2, 5].find((factor) => factor * magnitude >= rough) ?? 10);
  const [first, last] = [Math.ceil(low / step), Math.floor(high / step)];
  return { low, high, ticks: Array.from({ length: last - first + 1 }, (_, index) => (first + index) * step) };
}

/** `0.90 (0.5%)`. */
export function spreadText({ spread, middle }: Pick<Row, 'spread' | 'middle'>): string {
  if (spread === null || middle === null) return '—';
  // Orders that fit each other wait for the next round.
  if (spread < 0) return 'They meet';
  return `${spread.toFixed(2)} (${((spread / middle) * 100).toFixed(1)}%)`;
}

export function agoText(milliseconds: number): string {
  const minutes = Math.floor(milliseconds / 60_000);
  if (minutes < 1) return 'just now';
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  return hours < 48 ? `${hours} h ago` : `${Math.floor(hours / 24)} days ago`;
}
