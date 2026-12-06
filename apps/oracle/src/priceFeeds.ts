export interface SpotPriceSample {
  source: string;
  priceUsd: number;
}

export type SpotPriceFetcher = () => Promise<number>;

async function fetchJsonWithTimeout<T>(url: string, timeoutMs = 5_000): Promise<T> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(url, { signal: controller.signal });
    if (!res.ok) {
      throw new Error(`HTTP ${res.status} from ${url}`);
    }
    return (await res.json()) as T;
  } finally {
    clearTimeout(timer);
  }
}

async function fetchCoinbaseBchUsd(): Promise<SpotPriceSample> {
  const data = await fetchJsonWithTimeout<{ data?: { amount?: string } }>(
    'https://api.coinbase.com/v2/prices/BCH-USD/spot',
  );
  const parsed = Number(data.data?.amount);
  if (!Number.isFinite(parsed) || parsed <= 0) {
    throw new Error('Invalid Coinbase BCH-USD price');
  }
  return { source: 'coinbase', priceUsd: parsed };
}

async function fetchKrakenBchUsd(): Promise<SpotPriceSample> {
  const data = await fetchJsonWithTimeout<{
    result?: Record<string, { c?: [string, string] }>;
  }>('https://api.kraken.com/0/public/Ticker?pair=BCHUSD');
  const pairEntry = data.result ? Object.values(data.result)[0] : undefined;
  const parsed = Number(pairEntry?.c?.[0]);
  if (!Number.isFinite(parsed) || parsed <= 0) {
    throw new Error('Invalid Kraken BCHUSD price');
  }
  return { source: 'kraken', priceUsd: parsed };
}

async function fetchBitstampBchUsd(): Promise<SpotPriceSample> {
  const data = await fetchJsonWithTimeout<{ last?: string }>(
    'https://www.bitstamp.net/api/v2/ticker/bchusd/',
  );
  const parsed = Number(data.last);
  if (!Number.isFinite(parsed) || parsed <= 0) {
    throw new Error('Invalid Bitstamp BCHUSD price');
  }
  return { source: 'bitstamp', priceUsd: parsed };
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

/**
 * Fetches BCH/USD spot prices from multiple public exchanges and returns their median.
 */
export async function fetchMedianBchUsdSpotPrice(): Promise<number> {
  const results = await Promise.allSettled([
    fetchCoinbaseBchUsd(),
    fetchKrakenBchUsd(),
    fetchBitstampBchUsd(),
  ]);
  const valid = results
    .filter(
      (r): r is PromiseFulfilledResult<SpotPriceSample> =>
        r.status === 'fulfilled' && Number.isFinite(r.value.priceUsd),
    )
    .map((r) => r.value.priceUsd);

  if (valid.length === 0) {
    throw new Error('All upstream BCH/USD spot price feeds failed.');
  }
  return computeMedian(valid);
}
