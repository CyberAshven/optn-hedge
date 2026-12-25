import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ASK_AGAIN_MS, ServerAway, api } from './api';

const broken = new TypeError('Failed to fetch');
const answer = (body: unknown, status = 200): Response => new Response(JSON.stringify(body), { status });
const order = { id: 'ord-1' } as Parameters<typeof api.submitOrder>[0];

describe('requests to the server', () => {
  const fetch = vi.fn<typeof globalThis.fetch>();

  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal('fetch', fetch);
  });

  afterEach(() => {
    fetch.mockReset();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('asks a question again when the connection breaks', async () => {
    fetch.mockRejectedValueOnce(broken).mockResolvedValueOnce(answer({ offers: [] }));
    const asked = api.getOffers();
    await vi.advanceTimersByTimeAsync(ASK_AGAIN_MS - 1);
    expect(fetch).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(await asked).toEqual({ offers: [] });
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it('says that the server is away when the second time breaks as well', async () => {
    fetch.mockRejectedValue(broken);
    const asked = expect(api.getOffers()).rejects.toBeInstanceOf(ServerAway);
    await vi.advanceTimersByTimeAsync(ASK_AGAIN_MS);
    await asked;
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it('sends an order once only', async () => {
    fetch.mockRejectedValue(broken);
    await expect(api.submitOrder(order)).rejects.toBeInstanceOf(ServerAway);
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it('says why the server refuses something, and does not ask again', async () => {
    fetch.mockResolvedValue(answer({ error: 'Unknown series.' }, 400));
    await expect(api.getOffers()).rejects.toThrow('Unknown series.');
    expect(fetch).toHaveBeenCalledTimes(1);
  });
});
