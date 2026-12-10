import type {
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

export type OracleWithTick = OracleCatalogEntry & {
  latestTick: OraclePriceTick | null;
  /** False once the oracle's end date is too close for any new contract. */
  openForNewContracts: boolean;
  /** Latest maturity (unix seconds) that can still settle against this oracle. */
  latestSafeMaturityTimestamp: number;
};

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
  settle: (contractAddress: string) =>
    jsonFetch<{ contract: MatchedContract }>(
      `/api/v1/contracts/${encodeURIComponent(contractAddress)}/settle`,
      { method: 'POST' },
    ),
};
