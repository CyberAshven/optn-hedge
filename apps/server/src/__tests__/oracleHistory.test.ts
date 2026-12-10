import http from 'node:http';
import type { AddressInfo } from 'node:net';
import { afterEach, describe, expect, it } from 'vitest';
import { OracleService } from '../services/oracleService.js';
import { makeTestIdentity, signPriceMessage, type SignedTestMessage } from './fixtures.js';

interface HistoryRelay {
  url: string;
  queries: URLSearchParams[];
  close: () => Promise<void>;
}

/** Relay that serves stored messages newest first and honours the spec's data-sequence filters. */
async function startHistoryRelay(
  messages: SignedTestMessage[],
  publicKey: string,
): Promise<HistoryRelay> {
  const queries: URLSearchParams[] = [];
  const server = http.createServer((req, res) => {
    const params = new URL(req.url ?? '/', 'http://relay').searchParams;
    queries.push(params);
    const min = Number(params.get('minDataSequence') ?? '-Infinity');
    const max = Number(params.get('maxDataSequence') ?? 'Infinity');
    const count = Number(params.get('count') ?? '50');
    const selected = messages
      .filter((m) => m.sequence >= min && m.sequence <= max)
      .sort((a, b) => b.sequence - a.sequence)
      .slice(0, count)
      .map((m) => ({ message: m.messageHex, publicKey, signature: m.signatureHex }));
    res.setHeader('Content-Type', 'application/json');
    res.end(JSON.stringify({ oracleMessages: selected }));
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address() as AddressInfo;
  return {
    url: `http://127.0.0.1:${port}`,
    queries,
    close: () => new Promise<void>((resolve) => server.close(() => resolve())),
  };
}

const relays: HistoryRelay[] = [];
afterEach(async () => {
  await Promise.all(relays.splice(0).map((relay) => relay.close()));
});

describe('OracleService.getPriceMessagesFrom', () => {
  it('queries the relay by data-sequence range and stops at a message with a bad signature', async () => {
    const oracle = makeTestIdentity(9);
    const other = makeTestIdentity(10);
    const messages: SignedTestMessage[] = [];
    for (let sequence = 1; sequence <= 70; sequence += 1) {
      const signer = sequence === 60 ? other : oracle;
      messages.push(await signPriceMessage(signer.wif, 1_760_000_000 + sequence * 60, sequence, 40_000));
    }
    const relay = await startHistoryRelay(messages, oracle.publicKeyHex);
    relays.push(relay);
    const service = new OracleService({ primaryUrl: relay.url, fallbackUrl: null });

    const first = await service.getPriceMessagesFrom(oracle.publicKeyHex, 1, 50);
    expect(first.map((m) => m.priceSequence)).toEqual(
      Array.from({ length: 50 }, (_, i) => i + 1),
    );
    expect(relay.queries[0].get('minDataSequence')).toBe('1');
    expect(relay.queries[0].get('maxDataSequence')).toBe('50');
    expect(relay.queries[0].get('count')).toBe('50');

    // Sequence 60 is signed by another key: dropped, so the run ends at 59.
    const second = await service.getPriceMessagesFrom(oracle.publicKeyHex, 51, 50);
    expect(second.map((m) => m.priceSequence)).toEqual(
      Array.from({ length: 9 }, (_, i) => i + 51),
    );
  });

  it('serves from local history without a relay call once it reaches the latest tick', async () => {
    const oracle = makeTestIdentity(9);
    const relay = await startHistoryRelay([], oracle.publicKeyHex);
    relays.push(relay);
    const service = new OracleService({ primaryUrl: relay.url, fallbackUrl: null });
    const one = await signPriceMessage(oracle.wif, 1_760_000_060, 1, 40_000);
    const two = await signPriceMessage(oracle.wif, 1_760_000_120, 2, 40_100);
    service.seedTick({
      publicKey: oracle.publicKeyHex,
      unitCode: 'USD',
      unitName: 'US Dollar',
      pairLabel: 'BCH / USD',
      attestationScaling: 100,
      messageTimestamp: two.timestamp,
      messageSequence: 2,
      priceSequence: 2,
      priceValue: two.price,
      humanPrice: two.price / 100,
      rawMessageHex: two.messageHex,
      signatureHex: two.signatureHex,
      previousMessageHex: one.messageHex,
      previousSignatureHex: one.signatureHex,
      fetchedAtMs: Date.now(),
    });

    const local = await service.getPriceMessagesFrom(oracle.publicKeyHex, 1, 50);
    expect(local.map((m) => m.priceSequence)).toEqual([1, 2]);
    expect(relay.queries).toHaveLength(0);
  });
});
