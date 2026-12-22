import { numberToBinUint32LE, binToHex } from '@bitauth/libauth';
import { describe, expect, it } from 'vitest';
import { parseRpcUrls } from '../config.js';
import { medianHeaderTime } from '../services/chainClient.js';
import { PriceGuard } from '../services/priceGuard.js';

const NOW = 1_760_000_000_000;
const MAX_AGE_MS = 1_000_000;

function guard(fetchReference: (() => Promise<{ price: number; updatedAtMs: number }>) | null, now = () => NOW) {
  return new PriceGuard({ fetchReference, maxDeviationBps: 200, maxAgeMs: MAX_AGE_MS, now });
}

describe('PriceGuard', () => {
  it('accepts a price at the limit and rejects one just past it, in both directions', async () => {
    const g = guard(async () => ({ price: 400, updatedAtMs: NOW }));
    await g.refresh();
    expect(g.check('USD', 408)).toEqual({ ok: true, status: 'agrees' });
    expect(g.check('USD', 392)).toEqual({ ok: true, status: 'agrees' });
    expect(g.check('USD', 408.01)).toMatchObject({ ok: false, status: 'deviates' });
    expect(g.check('USD', 391.99)).toMatchObject({ ok: false, status: 'deviates' });
  });

  it('says so when it has nothing to compare with, and lets trading continue', async () => {
    expect(guard(null).check('USD', 1)).toEqual({ ok: true, status: 'unverified' });
    const failing = guard(async () => {
      throw new Error('rpc down');
    });
    await failing.refresh();
    expect(failing.check('USD', 1)).toEqual({ ok: true, status: 'unverified' });
    expect(failing.status(400)).toMatchObject({ enabled: true, status: 'unverified', lastError: 'rpc down' });
    const euro = guard(async () => ({ price: 400, updatedAtMs: NOW }));
    await euro.refresh();
    expect(euro.check('EUR', 1)).toEqual({ ok: true, status: 'unverified' });
  });

  it('keeps the last reference through a failed read, but not past its maximum age', async () => {
    let now = NOW;
    let healthy = true;
    const g = guard(
      async () => {
        if (!healthy) throw new Error('rpc down');
        return { price: 400, updatedAtMs: NOW };
      },
      () => now,
    );
    await g.refresh();
    healthy = false;
    await g.refresh();
    now = NOW + MAX_AGE_MS;
    expect(g.check('USD', 500).ok).toBe(false);
    now += 1;
    expect(g.check('USD', 500)).toEqual({ ok: true, status: 'unverified' });
    expect(g.status(500)).toMatchObject({ referencePriceUsd: null, lastError: 'rpc down' });
  });
});

describe('medianHeaderTime', () => {
  const header = (time: number): string => '00'.repeat(68) + binToHex(numberToBinUint32LE(time)) + '00'.repeat(8);

  it('takes the middle timestamp whatever the order', () => {
    const times = [50, 10, 30, 110, 90, 70, 20, 100, 60, 40, 80];
    expect(medianHeaderTime(times.map(header).join(''))).toBe(60);
  });

  it('rejects data that is not whole headers', () => {
    expect(() => medianHeaderTime('')).toThrow(/unexpected length/);
    expect(() => medianHeaderTime(header(1).slice(2))).toThrow(/unexpected length/);
  });
});

describe('parseRpcUrls', () => {
  it('has public defaults, takes a list and can be switched off', () => {
    expect(parseRpcUrls(undefined).length).toBeGreaterThan(0);
    expect(parseRpcUrls('')).toEqual(parseRpcUrls(undefined));
    expect(parseRpcUrls(' https://a.example , https://b.example,')).toEqual(['https://a.example', 'https://b.example']);
    expect(parseRpcUrls('off')).toEqual([]);
  });
});
