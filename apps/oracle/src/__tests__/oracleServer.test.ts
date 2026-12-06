import {
  encodePrivateKeyWif,
  hexToBin,
} from '@bitauth/libauth';
import { OracleData } from '@generalprotocols/price-oracle';
import { afterEach, describe, expect, it } from 'vitest';
import { createOptnOracleApp, type OptnOracleAppContext } from '../index.js';

describe('Self-hosted OPTN Price Oracle (apps/oracle)', () => {
  const apps: OptnOracleAppContext[] = [];

  afterEach(async () => {
    while (apps.length > 0) {
      const ctx = apps.pop();
      if (ctx) await ctx.stop();
    }
  });

  it('signs valid PriceOracle Schnorr messages with strictly monotonic sequences and serves them over HTTP', async () => {
    const priv = new Uint8Array(32).fill(42);
    const wif = encodePrivateKeyWif(priv, 'mainnet');

    let mockSpot = 412.35;
    const ctx = await createOptnOracleApp(
      {
        port: 0,
        host: '127.0.0.1',
        dataDir: ':memory:',
        mode: 'signer',
        privateKeyWif: wif,
        upstreamRelayUrl: null,
        pollIntervalMs: 60_000,
      },
      async () => mockSpot,
    );
    await ctx.start();
    apps.push(ctx);

    const address = ctx.server.address();
    if (!address || typeof address === 'string') {
      throw new Error('Failed to bind oracle HTTP server');
    }
    const baseUrl = `http://127.0.0.1:${address.port}`;
    const pubkeyHex = ctx.signer!.publicKeyHex;

    // Trigger a second price attestation
    mockSpot = 415.8;
    await ctx.pollOnce();

    const healthRes = await fetch(`${baseUrl}/api/v1/health`);
    expect(healthRes.ok).toBe(true);
    const health = (await healthRes.json()) as {
      ok: boolean;
      mode: string;
      signerPublicKey: string;
    };
    expect(health.ok).toBe(true);
    expect(health.mode).toBe('signer');
    expect(health.signerPublicKey).toBe(pubkeyHex);

    const msgRes = await fetch(
      `${baseUrl}/api/v1/oracleMessages?publicKey=${pubkeyHex}&count=2`,
    );
    expect(msgRes.ok).toBe(true);
    const { oracleMessages } = (await msgRes.json()) as {
      oracleMessages: Array<{
        message: string;
        publicKey: string;
        signature: string;
      }>;
    };
    expect(oracleMessages).toHaveLength(2);

    const newest = oracleMessages[0];
    const previous = oracleMessages[1];

    const newestVerified = await OracleData.verifyMessageSignature(
      hexToBin(newest.message),
      hexToBin(newest.signature),
      hexToBin(pubkeyHex),
    );
    const prevVerified = await OracleData.verifyMessageSignature(
      hexToBin(previous.message),
      hexToBin(previous.signature),
      hexToBin(pubkeyHex),
    );
    expect(newestVerified).toBe(true);
    expect(prevVerified).toBe(true);

    const parsedNew = await OracleData.parsePriceMessage(hexToBin(newest.message));
    const parsedPrev = await OracleData.parsePriceMessage(hexToBin(previous.message));
    expect(parsedNew.priceValue).toBe(41_580);
    expect(parsedPrev.priceValue).toBe(41_235);
    expect(parsedNew.priceSequence).toBe(parsedPrev.priceSequence + 1);
    expect(parsedNew.messageSequence).toBe(parsedPrev.messageSequence + 1);

    const metaRes = await fetch(
      `${baseUrl}/api/v1/oracleMetadata?publicKey=${pubkeyHex}&count=10`,
    );
    const { oracleMetadata } = (await metaRes.json()) as {
      oracleMetadata: Array<{ message: string; signature: string }>;
    };
    expect(oracleMetadata.length).toBeGreaterThanOrEqual(6);
  });
});
