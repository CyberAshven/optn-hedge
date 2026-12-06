import http from 'node:http';
import {
  binToHex,
  encodePrivateKeyWif,
  secp256k1,
} from '@bitauth/libauth';
import { OracleData } from '@generalprotocols/price-oracle';
import { ORACLE_CATALOG, type OracleCatalogEntry } from '@optn-hedge/shared';
import { afterEach, describe, expect, it } from 'vitest';
import { OracleService } from '../services/oracleService.js';

interface MockRelayHandle {
  url: string;
  setHealthy: (healthy: boolean) => void;
  setPrice: (priceValue: number, seq: number) => Promise<void>;
  close: () => Promise<void>;
}

async function startMockOracleRelay(
  seedByte: number,
  initialPrice: number,
): Promise<{ relay: MockRelayHandle; publicKey: string }> {
  const priv = new Uint8Array(32).fill(seedByte);
  const pub = secp256k1.derivePublicKeyCompressed(priv);
  if (typeof pub === 'string') throw new Error(pub);
  const publicKey = binToHex(pub);
  const wif = encodePrivateKeyWif(priv, 'mainnet');

  let healthy = true;
  let latestMsgHex = '';
  let latestSigHex = '';

  const updatePrice = async (priceValue: number, seq: number) => {
    const msg = await OracleData.createPriceMessage(
      1760000000 + seq * 60,
      seq,
      seq,
      priceValue,
    );
    const sig = await OracleData.signMessage(msg, wif);
    latestMsgHex = binToHex(msg);
    latestSigHex = binToHex(sig);
  };

  await updatePrice(initialPrice, 10);

  const server = http.createServer((req, res) => {
    if (!healthy) {
      res.statusCode = 503;
      res.setHeader('Content-Type', 'application/json');
      res.end(JSON.stringify({ error: 'simulated outage' }));
      return;
    }
    res.statusCode = 200;
    res.setHeader('Content-Type', 'application/json');
    res.end(
      JSON.stringify({
        oracleMessages: [
          {
            message: latestMsgHex,
            publicKey,
            signature: latestSigHex,
          },
        ],
      }),
    );
  });

  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') {
    throw new Error('Failed to bind mock oracle relay');
  }

  return {
    publicKey,
    relay: {
      url: `http://127.0.0.1:${address.port}`,
      setHealthy: (h) => {
        healthy = h;
      },
      setPrice: updatePrice,
      close: () =>
        new Promise<void>((resolve, reject) =>
          server.close((err) => (err ? reject(err) : resolve())),
        ),
    },
  };
}

describe('OracleService Primary -> Fallback redundancy', () => {
  const closers: Array<() => Promise<void>> = [];

  afterEach(async () => {
    while (closers.length > 0) {
      const fn = closers.pop();
      if (fn) await fn();
    }
  });

  it('uses fallback when primary is unset, switches to primary when configured, fails over on outage, and recovers automatically', async () => {
    const { relay: primary, publicKey } = await startMockOracleRelay(31, 45_000);
    closers.push(primary.close);

    // Fallback serves the same pubkey with a slightly different price so we can distinguish source.
    const { relay: fallback } = await startMockOracleRelay(31, 44_000);
    closers.push(fallback.close);

    const entry: OracleCatalogEntry = {
      ...ORACLE_CATALOG[0],
      publicKey,
    };

    // 1. Primary unset -> uses fallback cleanly with no failover error
    const fallbackOnly = new OracleService({
      primaryUrl: null,
      fallbackUrl: fallback.url,
      timeoutMs: 2_000,
    });
    const t0 = await fallbackOnly.fetchLatestTick(entry);
    expect(t0?.priceValue).toBe(44_000);
    expect(fallbackOnly.getRelayStatus().activeSource).toBe('fallback');
    expect(fallbackOnly.getRelayStatus().fallbackHealthy).toBe(true);
    expect(fallbackOnly.getRelayStatus().lastFailoverAt).toBeNull();

    // 2. Primary configured & healthy -> uses primary
    const redundant = new OracleService({
      primaryUrl: primary.url,
      fallbackUrl: fallback.url,
      timeoutMs: 2_000,
    });
    const t1 = await redundant.fetchLatestTick(entry);
    expect(t1?.priceValue).toBe(45_000);
    expect(redundant.getRelayStatus().activeSource).toBe('primary');
    expect(redundant.getRelayStatus().primaryHealthy).toBe(true);

    // 3. Primary goes down -> automatically fails over to fallback
    primary.setHealthy(false);
    const t2 = await redundant.fetchLatestTick(entry);
    expect(t2?.priceValue).toBe(44_000);
    expect(redundant.getRelayStatus().activeSource).toBe('fallback');
    expect(redundant.getRelayStatus().primaryHealthy).toBe(false);
    expect(redundant.getRelayStatus().fallbackHealthy).toBe(true);
    expect(redundant.getRelayStatus().lastFailoverAt).not.toBeNull();
    expect(redundant.getRelayStatus().lastError).toContain('503');

    // 4. Primary recovers -> automatically switches back to primary on next poll
    primary.setHealthy(true);
    await primary.setPrice(46_500, 12);
    const t3 = await redundant.fetchLatestTick(entry);
    expect(t3?.priceValue).toBe(46_500);
    expect(redundant.getRelayStatus().activeSource).toBe('primary');
    expect(redundant.getRelayStatus().primaryHealthy).toBe(true);
    expect(redundant.getRelayStatus().lastError).toBeNull();
  });
});
