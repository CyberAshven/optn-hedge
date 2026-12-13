import { describe, expect, it } from 'vitest';
import type { SeriesOrder } from '@optn-hedge/shared';
import { StateStore } from '../store.js';
import { BatchAuctionService, MAX_LISTED_ORDERS } from '../services/batchAuctionService.js';
import { OracleService } from '../services/oracleService.js';

function order(id: string, seq: number, seriesId: string, status: SeriesOrder['status']): SeriesOrder {
  return {
    id,
    seriesId,
    side: 'short',
    lots: 1,
    limitPremiumBps: 0,
    traderPubkey: '02'.padEnd(66, 'a'),
    receivedAtMs: seq,
    seq,
    fundingOutpoints: [`${'ab'.repeat(32)}:${seq}`],
    signature: `sig-${id}`,
    status,
    remainingLots: status === 'open' ? 1 : 0,
    filledLots: 0,
    contractAddresses: [],
  };
}

async function auctionWith(orders: SeriesOrder[]) {
  const store = new StateStore(':memory:');
  await store.init();
  await store.saveOrders(orders);
  return new BatchAuctionService({
    store,
    oracleService: new OracleService({ primaryUrl: null, fallbackUrl: null }),
    anyhedgeService: {} as never,
    engine: {} as never,
    chain: null as never,
    network: 'mainnet',
    oracleCatalog: [],
  });
}

describe('public order book', () => {
  it('lists open signed orders in time priority, signatures included', async () => {
    const auction = await auctionWith([
      order('c', 3, 'USD-HEDGE-1D', 'open'),
      order('a', 1, 'USD-HEDGE-1D', 'open'),
      order('b', 2, 'USD-LONG_2X-1D', 'open'),
      order('d', 4, 'USD-HEDGE-1D', 'filled'),
    ]);
    const open = auction.listOrders();
    expect(open.map((o) => o.id)).toEqual(['a', 'b', 'c']);
    expect(open[0].signature).toBe('sig-a');
    expect(open[0].fundingOutpoints).toHaveLength(1);
    expect(auction.listOrders({ seriesId: 'USD-HEDGE-1D' }).map((o) => o.id)).toEqual(['a', 'c']);
    expect(auction.listOrders({ status: 'filled' }).map((o) => o.id)).toEqual(['d']);
  });

  it('clamps the limit to 1..MAX_LISTED_ORDERS', async () => {
    const many = Array.from({ length: MAX_LISTED_ORDERS + 1 }, (_, i) =>
      order(`o${i}`, i + 1, 'USD-HEDGE-1D', 'open'),
    );
    const auction = await auctionWith(many);
    expect(auction.listOrders()).toHaveLength(MAX_LISTED_ORDERS);
    expect(auction.listOrders({ limit: MAX_LISTED_ORDERS + 1 })).toHaveLength(MAX_LISTED_ORDERS);
    expect(auction.listOrders({ limit: MAX_LISTED_ORDERS - 1 })).toHaveLength(MAX_LISTED_ORDERS - 1);
    expect(auction.listOrders({ limit: 0 })).toHaveLength(1);
    expect(auction.listOrders({ limit: -5 })).toHaveLength(1);
  });
});
