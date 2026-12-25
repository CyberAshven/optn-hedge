import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ServerAway, api } from '../api';
import type { SeriesOrder } from '../types';
import { placeOrder } from './orderActions';
import { type LocalOrderRecord, newestOrders, saveOrderRecord } from './records';
import type { WizardConnectWallet } from './wizardConnect';

vi.mock('../core/core', () => ({ loadCore: async () => () => ({}) }));
vi.mock('./sign', () => ({
  coinsWith: async () => [{ publicKey: '02aa', txid: 'aa', vout: 0 }],
  outpointOf: () => 'aa:0',
  signProof: async () => 'signed',
}));

const place = () =>
  placeOrder({} as WizardConnectWallet, { seriesId: 'USD-HEDGE-1D', side: 'short', lots: 1, limitPremiumBps: 0 });

beforeEach(() => {
  const kept = new Map<string, string>();
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => void kept.set(key, value),
  });
  vi.spyOn(api, 'requiredFunds').mockResolvedValue({ satoshis: '1000' } as never);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('remembers an order that is in the book', async () => {
  const sent = vi.spyOn(api, 'submitOrder').mockImplementation(async ({ id }) => ({ order: { id } as SeriesOrder }));
  const { id } = await place();
  expect(sent).toHaveBeenCalledTimes(1);
  expect(newestOrders().map(({ orderId }) => orderId)).toEqual([id]);
});

it('remembers an order that may be in the book, as its answer got lost', async () => {
  vi.spyOn(api, 'submitOrder').mockRejectedValue(new ServerAway());
  await expect(place()).rejects.toBeInstanceOf(ServerAway);
  expect(newestOrders()).toHaveLength(1);
});

it('forgets an order that the server refused, and no other', async () => {
  saveOrderRecord({ orderId: 'ord-earlier', placedAtMs: 1 } as LocalOrderRecord);
  vi.spyOn(api, 'submitOrder').mockRejectedValue(new Error('Lots must be more.'));
  await expect(place()).rejects.toThrow('Lots must be more.');
  expect(newestOrders().map(({ orderId }) => orderId)).toEqual(['ord-earlier']);
});

it('lists the newest orders first, and not without an end', () => {
  for (const placedAtMs of [2, 3, 1]) saveOrderRecord({ orderId: `ord-${placedAtMs}`, placedAtMs } as LocalOrderRecord);
  expect(newestOrders().map(({ placedAtMs }) => placedAtMs)).toEqual([3, 2, 1]);
  expect(newestOrders(2).map(({ placedAtMs }) => placedAtMs)).toEqual([3, 2]);
});
