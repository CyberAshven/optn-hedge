import type {
  BatchRecord,
  SeriesOrder,
  SeriesSummaryDto,
  SubmitFundingInputsRequest,
  SubmitFundingSignatureRequest,
  MutualCloseKind,
  OnchainOffer,
  OnchainOfferStatus,
  PreparedOfferSpend,
  PriceGuardStatusDto,
  TakeOnchainOfferRequest,
  SubmitMutualCloseRequest,
  SubmitOrderRequest,
  CreateOfferRequest,
  EnrichedP2POffer,
  FeeConfigSummaryDto,
  MatchedContract,
  OracleCatalogEntry,
  OraclePriceTick,
  OracleRelayStatusDto,
  RegisterFundingRequest,
  SimulationRequest,
  SimulationResponse,
  TakeOfferRequest,
} from '@optn-hedge/shared';
import type { Assets, Holding, OptionTerms } from './core/core';

export type OracleWithTick = OracleCatalogEntry & {
  latestTick: OraclePriceTick | null;
  /** False once the oracle's end date is too close for any new contract. */
  openForNewContracts: boolean;
  /** Latest maturity (unix seconds) that can still settle against this oracle. */
  latestSafeMaturityTimestamp: number;
};

export interface MutualClosePreview {
  kind: MutualCloseKind;
  settlementPrice?: string;
  shortPayoutSatoshis: string;
  longPayoutSatoshis: string;
  unsignedTransactionHex: string;
  walletConnectRequests: { short: string; long: string };
}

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

async function jsonFetch<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, {
    headers: { 'Content-Type': 'application/json', ...(init?.headers ?? {}) },
    ...init,
  });
  const text = await res.text();
  const data = text ? (JSON.parse(text) as unknown) : {};
  if (!res.ok) {
    const errMsg =
      typeof data === 'object' &&
      data !== null &&
      'error' in data &&
      typeof (data as { error: unknown }).error === 'string'
        ? (data as { error: string }).error
        : `HTTP ${res.status}`;
    throw new Error(errMsg);
  }
  return data as T;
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
  registerFunding: (contractAddress: string, body: RegisterFundingRequest) =>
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
      batchAuction?: boolean;
      onchainOffers?: boolean;
      chainVerification?: boolean;
      /** Options without an oracle can be traded here. */
      options?: boolean;
      priceGuard?: PriceGuardStatusDto;
    }>('/api/v1/health'),
  getOnchainOffers: (status: OnchainOfferStatus = 'open') =>
    jsonFetch<{ offers: OnchainOffer[] }>(`/api/v1/onchain-offers?status=${status}&limit=2000`),
  submitOnchainOffer: (body: { transactionHex: string } | { txid: string }) =>
    jsonFetch<{ offer: OnchainOffer }>('/api/v1/onchain-offers', { method: 'POST', body: JSON.stringify(body) }),
  prepareOnchainTake: (id: string, body: TakeOnchainOfferRequest) =>
    jsonFetch<{ prepared: PreparedOfferSpend }>(`/api/v1/onchain-offers/${encodeURIComponent(id)}/take`, {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  prepareOnchainCancel: (id: string) =>
    jsonFetch<{ prepared: PreparedOfferSpend }>(`/api/v1/onchain-offers/${encodeURIComponent(id)}/cancel`, {
      method: 'POST',
    }),
  submitOnchainSpend: (id: string, signedTransactionHex: string) =>
    jsonFetch<{ offer: OnchainOffer }>(`/api/v1/onchain-offers/${encodeURIComponent(id)}/submit`, {
      method: 'POST',
      body: JSON.stringify({ signedTransactionHex }),
    }),
  getSeries: () => jsonFetch<{ series: SeriesSummaryDto[] }>('/api/v1/series'),
  requiredFunds: (seriesId: string, side: string, lots: number, limitPremiumBps: number) =>
    jsonFetch<{ satoshis: string }>(
      `/api/v1/series/${encodeURIComponent(seriesId)}/required-funds?side=${side}&lots=${lots}&limitPremiumBps=${limitPremiumBps}`,
    ),
  getBatches: (seriesId?: string, limit = 10) =>
    jsonFetch<{ batches: BatchRecord[] }>(
      `/api/v1/batches?limit=${limit}${seriesId ? `&seriesId=${encodeURIComponent(seriesId)}` : ''}`,
    ),
  submitOrder: (body: SubmitOrderRequest) =>
    jsonFetch<{ order: SeriesOrder }>('/api/v1/orders', { method: 'POST', body: JSON.stringify(body) }),
  getOrder: (id: string) => jsonFetch<{ order: SeriesOrder }>(`/api/v1/orders/${encodeURIComponent(id)}`),
  cancelOrder: (id: string, signature: string) =>
    jsonFetch<{ order: SeriesOrder }>(`/api/v1/orders/${encodeURIComponent(id)}`, {
      method: 'DELETE',
      body: JSON.stringify({ signature }),
    }),
  /** The coins on these addresses: plain BCH, and with `tokens` also those that carry fungible tokens. */
  chainUtxos: (addresses: string[], tokens = false) =>
    jsonFetch<{ utxos: Array<Holding & { address: string; height: number }> }>('/api/v1/chain/utxos', {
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
  mutualClosePreview: (contractAddress: string, kind: MutualCloseKind, settlementPrice?: string) =>
    jsonFetch<{ preview: MutualClosePreview }>(
      `/api/v1/contracts/${encodeURIComponent(contractAddress)}/mutual-close/preview?kind=${kind}` +
        (settlementPrice ? `&settlementPrice=${encodeURIComponent(settlementPrice)}` : ''),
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
