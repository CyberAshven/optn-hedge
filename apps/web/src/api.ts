import type {
  BatchRecord,
  CreateOfferRequest,
  EnrichedP2POffer,
  FeeConfigSummaryDto,
  MarketSummary,
  MatchedContract,
  MutualCloseKind,
  NewOrder,
  OnchainOffer,
  OnchainOfferStatus,
  OracleCatalogEntry,
  OraclePriceTick,
  OracleRelayStatusDto,
  PriceGuardStatusDto,
  SeriesOrder,
  SeriesSummaryDto,
  SimulationRequest,
  SimulationResponse,
  SubmitFundingInputsRequest,
  SubmitFundingSignatureRequest,
  SubmitMutualCloseRequest,
  TakeOfferRequest,
  TakeOnchainOfferRequest,
} from './types';
import type { Assets, Holding, OptionTerms } from './core/core';
import { SERVER } from './server';

export type OracleWithTick = OracleCatalogEntry & {
  latestTick: OraclePriceTick | null;
  /** False once the oracle's end date is too close for any new contract. */
  openForNewContracts: boolean;
  /** Latest maturity (unix seconds) that can still settle against this oracle. */
  latestSafeMaturityTimestamp: number;
};

/** An option in the server's book. */
export interface OptionRecord {
  /** The coin of the offer, `txid:vout`. */
  id: string;
  kind: 'call' | 'put';
  terms: OptionTerms;
  status: 'open' | 'bought' | 'exercised' | 'settled' | 'expired' | 'cancelled' | 'refunded' | 'dropped';
  /** Where the collateral is, or was last. */
  coin: Holding;
  holderPubkey?: string;
  /** What the holder got when somebody settled the option after its end. */
  payout?: Assets;
  boughtTxid?: string;
  closedTxid?: string;
  createdAtMs: number;
}

/** Coins of the test network for an address that asked for some. */
export interface TestCoinGift {
  address: string;
  /** Missing while they are on their way. */
  txid?: string;
  satoshis: string | null;
}

/** Nobody answered. The page says so at the top, for all of its parts. */
export class ServerAway extends Error {
  constructor() {
    super('The server does not answer. Try again in a moment.');
  }
}

/** What a proxy says when the server behind it is gone. */
const GONE = [502, 503, 504];

/** How long to wait before a question is asked again. */
export const ASK_AGAIN_MS = 500;

/** Connections break now and then. A question can be asked a second time then, but an order must not go out twice. */
async function reach(url: string, init: RequestInit): Promise<Response> {
  for (let left = init.method === undefined ? 2 : 1; ; ) {
    const answer = await fetch(url, init).catch(() => null);
    if (answer) return answer;
    left -= 1;
    if (left === 0) throw new ServerAway();
    await new Promise((again) => setTimeout(again, ASK_AGAIN_MS));
  }
}

async function jsonFetch<T>(url: string, init?: RequestInit): Promise<T> {
  // Without a body there is nothing to name the type of, and a browser would ask a server on another host first.
  const type: HeadersInit = init?.body ? { 'Content-Type': 'application/json' } : {};
  const res = await reach(`${SERVER}${url}`, { ...init, headers: { ...type, ...init?.headers } });
  const data = (await res.json().catch(() => null)) as (T & { error?: string }) | null;
  if (res.ok && data !== null) return data;
  if (data?.error === undefined && GONE.includes(res.status)) throw new ServerAway();
  throw new Error(data?.error ?? `The server answered with an error (${res.status}).`);
}

export const api = {
  getOracles: (refresh = false) =>
    jsonFetch<{
      oracles: OracleWithTick[];
      oracleStatus?: OracleRelayStatusDto;
    }>(`/api/v1/oracles${refresh ? '?refresh=1' : ''}`),
  getFeeConfig: () => jsonFetch<FeeConfigSummaryDto>('/api/v1/fee-config'),
  simulate: (body: SimulationRequest) =>
    jsonFetch<SimulationResponse>('/api/v1/simulate', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  getOffers: (params?: { oraclePublicKey?: string; takerSide?: string }) => {
    const qs = new URLSearchParams();
    if (params?.oraclePublicKey) qs.set('oraclePublicKey', params.oraclePublicKey);
    if (params?.takerSide) qs.set('takerSide', params.takerSide);
    const suffix = qs.toString() ? `?${qs.toString()}` : '';
    return jsonFetch<{ offers: EnrichedP2POffer[] }>(`/api/v1/offers${suffix}`);
  },
  createOffer: (body: CreateOfferRequest) =>
    jsonFetch<{ offer: EnrichedP2POffer; cancelToken: string }>(
      '/api/v1/offers',
      { method: 'POST', body: JSON.stringify(body) },
    ),
  cancelOffer: (offerId: string, cancelToken: string) =>
    jsonFetch<{ ok: boolean; offerId: string }>(
      `/api/v1/offers/${encodeURIComponent(offerId)}`,
      {
        method: 'DELETE',
        headers: { 'x-cancel-token': cancelToken },
      },
    ),
  takeOffer: (offerId: string, body: TakeOfferRequest) =>
    jsonFetch<{ contract: MatchedContract }>(
      `/api/v1/offers/${encodeURIComponent(offerId)}/take`,
      { method: 'POST', body: JSON.stringify(body) },
    ),
  getContracts: () => jsonFetch<{ contracts: MatchedContract[] }>('/api/v1/contracts'),
  getContract: (contractAddress: string) =>
    jsonFetch<{ contract: MatchedContract }>(`/api/v1/contracts/${encodeURIComponent(contractAddress)}`),
  /** Without a `fundingTxId` the server searches the contract's address. */
  registerFunding: (contractAddress: string, body: { fundingTxId: string }) =>
    jsonFetch<{ contract: MatchedContract }>(
      `/api/v1/contracts/${encodeURIComponent(contractAddress)}/funding`,
      { method: 'POST', body: JSON.stringify(body) },
    ),
  checkSettlement: (contractAddress: string) =>
    jsonFetch<{ contract: MatchedContract }>(
      `/api/v1/contracts/${encodeURIComponent(contractAddress)}/check-settlement`,
      { method: 'POST' },
    ),
  health: () =>
    jsonFetch<{
      network: 'mainnet' | 'chipnet';
      /** The time at the server. */
      nowMs: number;
      batchAuction?: boolean;
      onchainOffers?: boolean;
      chainVerification?: boolean;
      /** Options without an oracle can be traded here. */
      options?: boolean;
      priceGuard?: PriceGuardStatusDto;
      /** How many offers each order book has. */
      onOffer: Record<'auction' | 'onchain' | 'direct' | 'options', number>;
    }>('/api/v1/health', { signal: AbortSignal.timeout(10_000) }),
  getOnchainOffers: (status: OnchainOfferStatus = 'open') =>
    jsonFetch<{ offers: OnchainOffer[] }>(`/api/v1/onchain-offers?status=${status}&limit=2000`),
  submitOnchainOffer: (body: { transactionHex: string } | { txid: string }) =>
    jsonFetch<{ offer: OnchainOffer }>('/api/v1/onchain-offers', { method: 'POST', body: JSON.stringify(body) }),
  prepareOnchainTake: (id: string, body: TakeOnchainOfferRequest) =>
    jsonFetch<{ prepared: { unsignedTransactionHex: string } }>(`/api/v1/onchain-offers/${encodeURIComponent(id)}/take`, {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  submitOnchainSpend: (id: string, signedTransactionHex: string) =>
    jsonFetch<{ offer: OnchainOffer }>(`/api/v1/onchain-offers/${encodeURIComponent(id)}/submit`, {
      method: 'POST',
      body: JSON.stringify({ signedTransactionHex }),
    }),
  /** The best prices of the order book for every end date. */
  getMarket: () => jsonFetch<MarketSummary>('/api/v1/market'),
  getSeries: () => jsonFetch<{ series: SeriesSummaryDto[] }>('/api/v1/series'),
  requiredFunds: (seriesId: string, side: string, lots: number, limitPremiumBps: number) =>
    jsonFetch<{ satoshis: string }>(
      `/api/v1/series/${encodeURIComponent(seriesId)}/required-funds?side=${side}&lots=${lots}&limitPremiumBps=${limitPremiumBps}`,
    ),
  /** The newest rounds of the auction in which somebody traded. */
  getTrades: (seriesId: string, limit: number) =>
    jsonFetch<{ batches: BatchRecord[] }>(
      `/api/v1/batches?traded=true&limit=${limit}&seriesId=${encodeURIComponent(seriesId)}`,
    ),
  submitOrder: (body: NewOrder & { signature: string }) =>
    jsonFetch<{ order: SeriesOrder }>('/api/v1/orders', { method: 'POST', body: JSON.stringify(body) }),
  getOrder: (id: string) => jsonFetch<{ order: SeriesOrder }>(`/api/v1/orders/${encodeURIComponent(id)}`),
  cancelOrder: (id: string, signature: string) =>
    jsonFetch<{ order: SeriesOrder }>(`/api/v1/orders/${encodeURIComponent(id)}`, {
      method: 'DELETE',
      body: JSON.stringify({ signature }),
    }),
  /**
   * The coins on these addresses: plain BCH, and with `tokens` also those that carry fungible tokens. An open order or
   * a contract waits for those that are `inUse`.
   */
  chainUtxos: (addresses: string[], tokens = false) =>
    jsonFetch<{ utxos: Array<Holding & { address: string; height: number; inUse?: boolean }> }>('/api/v1/chain/utxos', {
      method: 'POST',
      body: JSON.stringify({ addresses, tokens }),
    }),
  /** The options on offer, or every option that one of the keys wrote or bought. */
  getOptions: (publicKeys?: string[]) =>
    jsonFetch<{ options: OptionRecord[] }>(
      `/api/v1/options${publicKeys ? `?publicKeys=${publicKeys.join(',')}` : ''}`,
    ),
  submitOptions: (body: { transactionHex: string } | { txid: string }) =>
    jsonFetch<{ options: OptionRecord[] }>('/api/v1/options', { method: 'POST', body: JSON.stringify(body) }),
  submitOptionSpends: (signedTransactionHex: string) =>
    jsonFetch<{ options: OptionRecord[] }>('/api/v1/options/submit', {
      method: 'POST',
      body: JSON.stringify({ signedTransactionHex }),
    }),
  claimTestDollars: (signedTransactionHex: string) =>
    jsonFetch<{ txid: string }>('/api/v1/test-dollars', {
      method: 'POST',
      body: JSON.stringify({ signedTransactionHex }),
    }),
  /** Asks for test coins once, and after that how it stands with them. */
  askForTestCoins: (address: string) =>
    jsonFetch<{ gift: TestCoinGift }>('/api/v1/test-coins', { method: 'POST', body: JSON.stringify({ address }) }),
  submitFundingInputs: (contractAddress: string, body: SubmitFundingInputsRequest) =>
    jsonFetch<{ contract: MatchedContract }>(
      `/api/v1/contracts/${encodeURIComponent(contractAddress)}/funding/inputs`,
      { method: 'POST', body: JSON.stringify(body) },
    ),
  submitFundingSignature: (contractAddress: string, body: SubmitFundingSignatureRequest) =>
    jsonFetch<{ contract: MatchedContract }>(
      `/api/v1/contracts/${encodeURIComponent(contractAddress)}/funding/signature`,
      { method: 'POST', body: JSON.stringify(body) },
    ),
  submitMutualClose: (contractAddress: string, body: SubmitMutualCloseRequest) =>
    jsonFetch<{ contract: MatchedContract }>(
      `/api/v1/contracts/${encodeURIComponent(contractAddress)}/mutual-close`,
      { method: 'POST', body: JSON.stringify(body) },
    ),
  settle: (contractAddress: string) =>
    jsonFetch<{ contract: MatchedContract }>(
      `/api/v1/contracts/${encodeURIComponent(contractAddress)}/settle`,
      { method: 'POST' },
    ),
};
