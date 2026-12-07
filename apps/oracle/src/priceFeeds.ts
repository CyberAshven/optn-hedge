import { hexToBin } from '@bitauth/libauth';
import { OracleData } from '@generalprotocols/price-oracle';
import { isWithinReferenceBand, type ReferenceBand } from './difficultyReference.js';

/**
 * BCH/USD price basket for the OPTN signer.
 *
 * Sources are grouped by what can make them wrong together:
 * - `usd_exchange`: spot books quoted in real USD;
 * - `stablecoin_exchange`: BCH/USDT books, converted with a live USDT/USD rate
 *   (one de-peg moves all of them at once);
 * - `oracle_network`: other oracles (Chainlink, GP's oracle, Pyth). Their
 *   signatures cannot be checked by a BCH contract, so they are inputs only.
 *
 * The signed price is the median of the group medians. The signer skips a tick
 * (signs nothing) whenever the basket cannot produce a trustworthy price;
 * AnyHedge v0.12 only needs consecutive price sequences, not continuous time.
 */

export type SourceGroup = 'usd_exchange' | 'stablecoin_exchange' | 'oracle_network';

export interface PriceObservation {
  source: string;
  group: SourceGroup;
  /** Price in USD (stablecoin quotes are converted before aggregation). */
  priceUsd: number;
  /** Venue timestamp in ms, or fetch time when the venue gives none. */
  observedAtMs: number;
  /** (ask - bid) / mid, when known. */
  spreadFraction?: number;
  /** Max acceptable age for this source in ms (overrides policy default). */
  maxAgeMs?: number;
}

export interface StablecoinQuote {
  source: string;
  /** BCH price in USDT. */
  priceUsdt: number;
  observedAtMs: number;
  spreadFraction?: number;
}

export interface BasketPolicy {
  maxSpreadFraction: number;
  maxAgeMs: number;
  /** Drop inputs further than this from the preliminary median. */
  outlierFraction: number;
  minAcceptedInputs: number;
  minUsdExchangeInputs: number;
  /** USDT/USD must stay within 1 +/- this, else stablecoin books are dropped. */
  usdtDepegFraction: number;
  /** USDT/USD venues must agree within this, else stablecoin books are dropped. */
  usdtDisagreementFraction: number;
  /** A move larger than this vs the last signed price needs >= 2 agreeing groups. */
  maxUnconfirmedJumpFraction: number;
}

export const DEFAULT_BASKET_POLICY: BasketPolicy = {
  maxSpreadFraction: 0.005,
  maxAgeMs: 60_000,
  outlierFraction: 0.01,
  minAcceptedInputs: 3,
  minUsdExchangeInputs: 2,
  usdtDepegFraction: 0.01,
  usdtDisagreementFraction: 0.003,
  maxUnconfirmedJumpFraction: 0.1,
};

export interface RejectedObservation {
  source: string;
  group: SourceGroup | 'usdt_rate';
  reason: string;
}

export interface BasketResult {
  priceUsd: number;
  groupMedians: Partial<Record<SourceGroup, number>>;
  accepted: PriceObservation[];
  rejected: RejectedObservation[];
  usdtUsd: number | null;
  computedAtMs: number;
}

export class BasketError extends Error {
  readonly rejected: RejectedObservation[];
  constructor(message: string, rejected: RejectedObservation[]) {
    super(message);
    this.name = 'BasketError';
    this.rejected = rejected;
  }
}

export function computeMedian(values: number[]): number {
  if (values.length === 0) {
    throw new Error('Cannot compute median of empty price list');
  }
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  if (sorted.length % 2 === 1) {
    return sorted[mid];
  }
  return (sorted[mid - 1] + sorted[mid]) / 2;
}

const relDiff = (a: number, b: number): number => Math.abs(a - b) / b;

export function aggregateBasket(args: {
  observations: PriceObservation[];
  stablecoinQuotes?: StablecoinQuote[];
  usdtUsdRates?: PriceObservation[];
  nowMs: number;
  lastSignedPriceUsd?: number | null;
  difficultyReferenceUsd?: number | null;
  difficultyBand?: ReferenceBand;
  policy?: Partial<BasketPolicy>;
}): BasketResult {
  const policy = { ...DEFAULT_BASKET_POLICY, ...args.policy };
  const rejected: RejectedObservation[] = [];

  const fresh = (o: { observedAtMs: number; maxAgeMs?: number }) =>
    args.nowMs - o.observedAtMs <= (o.maxAgeMs ?? policy.maxAgeMs) &&
    o.observedAtMs - args.nowMs <= 5_000;

  const candidates: PriceObservation[] = [];
  const consider = (o: PriceObservation) => {
    if (!(o.priceUsd > 0) || !Number.isFinite(o.priceUsd)) {
      rejected.push({ source: o.source, group: o.group, reason: 'invalid price' });
    } else if (!fresh(o)) {
      rejected.push({ source: o.source, group: o.group, reason: 'stale' });
    } else if (o.spreadFraction !== undefined && o.spreadFraction > policy.maxSpreadFraction) {
      rejected.push({ source: o.source, group: o.group, reason: 'spread too wide' });
    } else {
      candidates.push(o);
    }
  };
  args.observations.forEach(consider);

  // Stablecoin books only count when USDT/USD is live, pegged and agreed.
  let usdtUsd: number | null = null;
  const quotes = args.stablecoinQuotes ?? [];
  if (quotes.length > 0) {
    const rates = (args.usdtUsdRates ?? [])
      .filter((r) => r.priceUsd > 0 && fresh(r))
      .map((r) => r.priceUsd);
    let reason: string | null = null;
    const rate = rates.length >= 2 ? computeMedian(rates) : null;
    if (rate === null) {
      reason = 'fewer than 2 live USDT/USD rates';
    } else if (Math.abs(rate - 1) > policy.usdtDepegFraction) {
      reason = `USDT/USD ${rate.toFixed(4)} off peg`;
    } else if ((Math.max(...rates) - Math.min(...rates)) / rate > policy.usdtDisagreementFraction) {
      reason = 'USDT/USD venues disagree';
    }
    if (reason !== null || rate === null) {
      for (const q of quotes) {
        rejected.push({ source: q.source, group: 'stablecoin_exchange', reason: reason ?? 'no rate' });
      }
    } else {
      usdtUsd = rate;
      for (const q of quotes) {
        consider({
          source: q.source,
          group: 'stablecoin_exchange',
          priceUsd: q.priceUsdt * rate,
          observedAtMs: q.observedAtMs,
          spreadFraction: q.spreadFraction,
        });
      }
    }
  }

  if (candidates.length === 0) {
    throw new BasketError('No usable price inputs.', rejected);
  }

  const preliminary = computeMedian(candidates.map((c) => c.priceUsd));
  const accepted: PriceObservation[] = [];
  for (const c of candidates) {
    if (relDiff(c.priceUsd, preliminary) > policy.outlierFraction) {
      rejected.push({ source: c.source, group: c.group, reason: 'outlier vs median' });
    } else {
      accepted.push(c);
    }
  }

  const usdCount = accepted.filter((a) => a.group === 'usd_exchange').length;
  if (accepted.length < policy.minAcceptedInputs || usdCount < policy.minUsdExchangeInputs) {
    throw new BasketError(
      `Quorum not met: ${accepted.length} inputs (${usdCount} real-USD); need ` +
        `${policy.minAcceptedInputs} (${policy.minUsdExchangeInputs} real-USD).`,
      rejected,
    );
  }

  const groupMedians: Partial<Record<SourceGroup, number>> = {};
  for (const group of ['usd_exchange', 'stablecoin_exchange', 'oracle_network'] as const) {
    const values = accepted.filter((a) => a.group === group).map((a) => a.priceUsd);
    if (values.length > 0) groupMedians[group] = computeMedian(values);
  }
  const medians = Object.values(groupMedians) as number[];
  const priceUsd = computeMedian(medians);

  if (args.lastSignedPriceUsd && args.lastSignedPriceUsd > 0) {
    const jump = relDiff(priceUsd, args.lastSignedPriceUsd);
    const agreeingGroups = medians.filter(
      (m) => relDiff(m, priceUsd) <= policy.outlierFraction,
    ).length;
    if (jump > policy.maxUnconfirmedJumpFraction && agreeingGroups < 2) {
      throw new BasketError(
        `Price moved ${(jump * 100).toFixed(1)}% since the last signed price and only ` +
          `${agreeingGroups} source group confirms it.`,
        rejected,
      );
    }
  }

  if (args.difficultyReferenceUsd && args.difficultyReferenceUsd > 0) {
    if (!isWithinReferenceBand(priceUsd, args.difficultyReferenceUsd, args.difficultyBand)) {
      throw new BasketError(
        `Basket price ${priceUsd.toFixed(2)} is outside the difficulty reference band ` +
          `around ${args.difficultyReferenceUsd.toFixed(2)}.`,
        rejected,
      );
    }
  }

  return {
    priceUsd,
    groupMedians,
    accepted,
    rejected,
    usdtUsd,
    computedAtMs: args.nowMs,
  };
}

// ---------------------------------------------------------------------------
// Source fetchers. Endpoints and fields were checked live on 2026-12-07.
// ---------------------------------------------------------------------------

async function fetchJsonWithTimeout<T>(
  url: string,
  init?: RequestInit,
  timeoutMs = 5_000,
): Promise<T> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(url, { ...init, signal: controller.signal });
    if (!res.ok) {
      throw new Error(`HTTP ${res.status} from ${url}`);
    }
    return (await res.json()) as T;
  } finally {
    clearTimeout(timer);
  }
}

function midAndSpread(bid: number, ask: number): { mid: number; spread: number } {
  if (!(bid > 0) || !(ask > 0) || ask < bid) {
    throw new Error(`Invalid bid/ask ${bid}/${ask}`);
  }
  const mid = (bid + ask) / 2;
  return { mid, spread: (ask - bid) / mid };
}

export type ObservationFetcher = () => Promise<PriceObservation>;

export const fetchCoinbase: ObservationFetcher = async () => {
  const d = await fetchJsonWithTimeout<{ bid?: string; ask?: string; time?: string }>(
    'https://api.exchange.coinbase.com/products/BCH-USD/ticker',
  );
  const { mid, spread } = midAndSpread(Number(d.bid), Number(d.ask));
  const t = Date.parse(d.time ?? '');
  return {
    source: 'coinbase',
    group: 'usd_exchange',
    priceUsd: mid,
    spreadFraction: spread,
    observedAtMs: Number.isFinite(t) ? t : Date.now(),
  };
};

export const fetchKraken: ObservationFetcher = async () => {
  const d = await fetchJsonWithTimeout<{
    error?: string[];
    result?: Record<string, { a?: [string]; b?: [string] }>;
  }>('https://api.kraken.com/0/public/Ticker?pair=BCHUSD');
  const entry = d.result ? Object.values(d.result)[0] : undefined;
  const { mid, spread } = midAndSpread(Number(entry?.b?.[0]), Number(entry?.a?.[0]));
  return {
    source: 'kraken',
    group: 'usd_exchange',
    priceUsd: mid,
    spreadFraction: spread,
    observedAtMs: Date.now(),
  };
};

export const fetchBitstamp: ObservationFetcher = async () => {
  const d = await fetchJsonWithTimeout<{ bid?: string; ask?: string; timestamp?: string }>(
    'https://www.bitstamp.net/api/v2/ticker/bchusd/',
  );
  const { mid, spread } = midAndSpread(Number(d.bid), Number(d.ask));
  const ts = Number(d.timestamp) * 1000;
  return {
    source: 'bitstamp',
    group: 'usd_exchange',
    priceUsd: mid,
    spreadFraction: spread,
    observedAtMs: Number.isFinite(ts) && ts > 0 ? ts : Date.now(),
  };
};

export const fetchCryptoCom: ObservationFetcher = async () => {
  // Field names b (bid) / k (ask) / t (ms) inferred from live values, not docs.
  const d = await fetchJsonWithTimeout<{
    result?: { data?: Array<{ b?: string; k?: string; t?: number }> };
  }>('https://api.crypto.com/exchange/v1/public/get-tickers?instrument_name=BCH_USD');
  const row = d.result?.data?.[0];
  const { mid, spread } = midAndSpread(Number(row?.b), Number(row?.k));
  return {
    source: 'crypto.com',
    group: 'usd_exchange',
    priceUsd: mid,
    spreadFraction: spread,
    observedAtMs: Number(row?.t) > 0 ? Number(row?.t) : Date.now(),
  };
};

export type StablecoinFetcher = () => Promise<StablecoinQuote>;

export const fetchBinanceUsdt: StablecoinFetcher = async () => {
  const d = await fetchJsonWithTimeout<{ bidPrice?: string; askPrice?: string; closeTime?: number }>(
    'https://api.binance.com/api/v3/ticker/24hr?symbol=BCHUSDT',
  );
  const { mid, spread } = midAndSpread(Number(d.bidPrice), Number(d.askPrice));
  return { source: 'binance', priceUsdt: mid, spreadFraction: spread, observedAtMs: d.closeTime ?? Date.now() };
};

export const fetchOkxUsdt: StablecoinFetcher = async () => {
  const d = await fetchJsonWithTimeout<{ data?: Array<{ bidPx?: string; askPx?: string; ts?: string }> }>(
    'https://www.okx.com/api/v5/market/ticker?instId=BCH-USDT',
  );
  const row = d.data?.[0];
  const { mid, spread } = midAndSpread(Number(row?.bidPx), Number(row?.askPx));
  return { source: 'okx', priceUsdt: mid, spreadFraction: spread, observedAtMs: Number(row?.ts) || Date.now() };
};

export const fetchBybitUsdt: StablecoinFetcher = async () => {
  const d = await fetchJsonWithTimeout<{
    time?: number;
    result?: { list?: Array<{ bid1Price?: string; ask1Price?: string }> };
  }>('https://api.bybit.com/v5/market/tickers?category=spot&symbol=BCHUSDT');
  const row = d.result?.list?.[0];
  const { mid, spread } = midAndSpread(Number(row?.bid1Price), Number(row?.ask1Price));
  return { source: 'bybit', priceUsdt: mid, spreadFraction: spread, observedAtMs: d.time ?? Date.now() };
};

export const USDT_USD_FETCHERS: ObservationFetcher[] = [
  async () => {
    const d = await fetchJsonWithTimeout<{ result?: Record<string, { a?: [string]; b?: [string] }> }>(
      'https://api.kraken.com/0/public/Ticker?pair=USDTUSD',
    );
    const e = d.result ? Object.values(d.result)[0] : undefined;
    const { mid } = midAndSpread(Number(e?.b?.[0]), Number(e?.a?.[0]));
    return { source: 'kraken-usdt', group: 'usd_exchange', priceUsd: mid, observedAtMs: Date.now() };
  },
  async () => {
    const d = await fetchJsonWithTimeout<{ bid?: string; ask?: string }>(
      'https://api.exchange.coinbase.com/products/USDT-USD/ticker',
    );
    const { mid } = midAndSpread(Number(d.bid), Number(d.ask));
    return { source: 'coinbase-usdt', group: 'usd_exchange', priceUsd: mid, observedAtMs: Date.now() };
  },
  async () => {
    const d = await fetchJsonWithTimeout<{ bid?: string; ask?: string }>(
      'https://www.bitstamp.net/api/v2/ticker/usdtusd/',
    );
    const { mid } = midAndSpread(Number(d.bid), Number(d.ask));
    return { source: 'bitstamp-usdt', group: 'usd_exchange', priceUsd: mid, observedAtMs: Date.now() };
  },
];

/** Chainlink BCH/USD proxy on BNB Chain (heartbeat 900 s, deviation 0.3%, 8 decimals). */
export const CHAINLINK_BSC_BCH_USD_PROXY = '0x43d80f616DAf0b0B42a928EeD32147dC59027D41';
const LATEST_ROUND_DATA_SELECTOR = '0xfeaf968c';

/** Decode latestRoundData(): (roundId, answer, startedAt, updatedAt, answeredInRound). */
export function decodeLatestRoundData(
  resultHex: string,
  decimals: number,
): { price: number; updatedAtMs: number } {
  const hex = resultHex.startsWith('0x') ? resultHex.slice(2) : resultHex;
  if (!/^[0-9a-fA-F]{320}$/.test(hex)) {
    throw new Error('Unexpected latestRoundData result length');
  }
  const word = (i: number) => BigInt(`0x${hex.slice(i * 64, (i + 1) * 64)}`);
  let answer = word(1);
  if (answer >= 1n << 255n) answer -= 1n << 256n;
  if (answer <= 0n) throw new Error('Non-positive Chainlink answer');
  return {
    price: Number(answer) / 10 ** decimals,
    updatedAtMs: Number(word(3)) * 1000,
  };
}

export function makeChainlinkFetcher(opts: {
  rpcUrls: string[];
  proxyAddress?: string;
  decimals?: number;
  heartbeatMs?: number;
}): ObservationFetcher {
  const proxy = opts.proxyAddress ?? CHAINLINK_BSC_BCH_USD_PROXY;
  const decimals = opts.decimals ?? 8;
  const maxAgeMs = (opts.heartbeatMs ?? 900_000) + 60_000;
  return async () => {
    let lastError: unknown = null;
    for (const url of opts.rpcUrls) {
      try {
        const d = await fetchJsonWithTimeout<{ result?: string; error?: { message?: string } }>(url, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            jsonrpc: '2.0',
            id: 1,
            method: 'eth_call',
            params: [{ to: proxy, data: LATEST_ROUND_DATA_SELECTOR }, 'latest'],
          }),
        });
        if (!d.result) throw new Error(d.error?.message ?? 'empty eth_call result');
        const { price, updatedAtMs } = decodeLatestRoundData(d.result, decimals);
        return {
          source: 'chainlink-bsc',
          group: 'oracle_network',
          priceUsd: price,
          observedAtMs: updatedAtMs,
          maxAgeMs,
        };
      } catch (error) {
        lastError = error;
      }
    }
    throw lastError instanceof Error ? lastError : new Error('All Chainlink RPCs failed');
  };
}

/** Reads another PriceOracle (e.g. GP's USD oracle) from a relay and checks its signature. */
export function makePriceOracleFetcher(opts: {
  relayUrl: string;
  publicKey: string;
  attestationScaling: number;
  source: string;
}): ObservationFetcher {
  return async () => {
    const url = `${opts.relayUrl.replace(/\/+$/, '')}/api/v1/oracleMessages?publicKey=${encodeURIComponent(
      opts.publicKey,
    )}&count=1`;
    const d = await fetchJsonWithTimeout<{
      oracleMessages?: Array<{ message: string; signature: string }>;
    }>(url);
    const m = d.oracleMessages?.[0];
    if (!m) throw new Error(`${opts.source}: no messages`);
    const msg = hexToBin(m.message);
    const ok = await OracleData.verifyMessageSignature(
      msg,
      hexToBin(m.signature),
      hexToBin(opts.publicKey),
    );
    if (!ok) throw new Error(`${opts.source}: invalid signature`);
    const parsed = await OracleData.parsePriceMessage(msg);
    return {
      source: opts.source,
      group: 'oracle_network',
      priceUsd: parsed.priceValue / opts.attestationScaling,
      observedAtMs: parsed.messageTimestamp * 1000,
    };
  };
}

export interface BasketSources {
  observations: ObservationFetcher[];
  stablecoins: StablecoinFetcher[];
  usdtUsd: ObservationFetcher[];
}

export const DEFAULT_EXCHANGE_SOURCES: BasketSources = {
  observations: [fetchCoinbase, fetchKraken, fetchBitstamp, fetchCryptoCom],
  stablecoins: [fetchBinanceUsdt, fetchOkxUsdt, fetchBybitUsdt],
  usdtUsd: USDT_USD_FETCHERS,
};

async function settled<T>(fetchers: Array<() => Promise<T>>): Promise<{
  values: T[];
  errors: string[];
}> {
  const results = await Promise.allSettled(fetchers.map((f) => f()));
  const values: T[] = [];
  const errors: string[] = [];
  for (const r of results) {
    if (r.status === 'fulfilled') values.push(r.value);
    else errors.push(r.reason instanceof Error ? r.reason.message : String(r.reason));
  }
  return { values, errors };
}

/** Fetch every source in parallel; failed sources are reported, not fatal. */
export async function collectBasketInputs(sources: BasketSources): Promise<{
  observations: PriceObservation[];
  stablecoinQuotes: StablecoinQuote[];
  usdtUsdRates: PriceObservation[];
  fetchErrors: string[];
}> {
  const [obs, stable, usdt] = await Promise.all([
    settled(sources.observations),
    settled(sources.stablecoins),
    settled(sources.usdtUsd),
  ]);
  return {
    observations: obs.values,
    stablecoinQuotes: stable.values,
    usdtUsdRates: usdt.values,
    fetchErrors: [...obs.errors, ...stable.errors, ...usdt.errors],
  };
}

export type SpotPriceFetcher = () => Promise<number>;
