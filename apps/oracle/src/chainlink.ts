/** Chainlink BCH/USD proxy on BNB Chain (heartbeat 900 s, deviation 0.3%, 8 decimals). */
export const CHAINLINK_BSC_BCH_USD_PROXY = '0x43d80f616DAf0b0B42a928EeD32147dC59027D41';
export const CHAINLINK_BSC_HEARTBEAT_MS = 900_000;
const LATEST_ROUND_DATA_SELECTOR = '0xfeaf968c';

export interface ChainlinkPrice {
  price: number;
  updatedAtMs: number;
}

/** Decode latestRoundData(): (roundId, answer, startedAt, updatedAt, answeredInRound). */
export function decodeLatestRoundData(resultHex: string, decimals: number): ChainlinkPrice {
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

/** Reads the feed with `eth_call`, trying each JSON-RPC URL in turn. */
export async function fetchChainlinkPrice(opts: {
  rpcUrls: ReadonlyArray<string>;
  proxyAddress?: string;
  decimals?: number;
  timeoutMs?: number;
}): Promise<ChainlinkPrice> {
  let lastError: unknown = null;
  for (const url of opts.rpcUrls) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), opts.timeoutMs ?? 5_000);
    try {
      const res = await fetch(url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          jsonrpc: '2.0',
          id: 1,
          method: 'eth_call',
          params: [
            { to: opts.proxyAddress ?? CHAINLINK_BSC_BCH_USD_PROXY, data: LATEST_ROUND_DATA_SELECTOR },
            'latest',
          ],
        }),
        signal: controller.signal,
      });
      if (!res.ok) throw new Error(`HTTP ${res.status} from ${url}`);
      const body = (await res.json()) as { result?: string; error?: { message?: string } };
      if (!body.result) throw new Error(body.error?.message ?? 'empty eth_call result');
      return decodeLatestRoundData(body.result, opts.decimals ?? 8);
    } catch (error) {
      lastError = error;
    } finally {
      clearTimeout(timer);
    }
  }
  throw lastError instanceof Error ? lastError : new Error('All Chainlink RPCs failed');
}
