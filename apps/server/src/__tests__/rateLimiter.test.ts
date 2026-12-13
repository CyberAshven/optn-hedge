import http from 'node:http';
import type { AddressInfo } from 'node:net';
import express from 'express';
import { describe, expect, it } from 'vitest';
import {
  ConnectionLimiter,
  TokenBucketLimiter,
  classifyRequest,
  clientIpFromHeaders,
  createRateLimitMiddleware,
  parseTrustProxy,
} from '../services/rateLimiter.js';
import { readLimit } from '../config.js';

describe('TokenBucketLimiter', () => {
  it('allows exactly perMinute in a burst and refills one token after 60s/perMinute', () => {
    let now = 1_000_000;
    const limiter = new TokenBucketLimiter(60, () => now);
    for (let i = 0; i < 60; i += 1) expect(limiter.take('a').allowed).toBe(true);
    const rejected = limiter.take('a');
    expect(rejected).toEqual({ allowed: false, retryAfterMs: 1000 });
    now += 999;
    expect(limiter.take('a').allowed).toBe(false);
    now += 1;
    expect(limiter.take('a').allowed).toBe(true);
    expect(limiter.take('a').allowed).toBe(false);
  });

  it('keeps keys independent', () => {
    const limiter = new TokenBucketLimiter(1, () => 0);
    expect(limiter.take('a').allowed).toBe(true);
    expect(limiter.take('a').allowed).toBe(false);
    expect(limiter.take('b').allowed).toBe(true);
  });

  it('never refills above the burst size', () => {
    let now = 0;
    const limiter = new TokenBucketLimiter(2, () => now);
    limiter.take('a');
    now += 10 * 60_000;
    expect(limiter.take('a').allowed).toBe(true);
    expect(limiter.take('a').allowed).toBe(true);
    expect(limiter.take('a').allowed).toBe(false);
  });

  it('bounds memory: drops idle buckets first, then the oldest', () => {
    let now = 0;
    const limiter = new TokenBucketLimiter(60, () => now, 2);
    limiter.take('a');
    limiter.take('b');
    expect(limiter.size).toBe(2);
    // Both still owe a token: the oldest ('a') is evicted.
    limiter.take('c');
    expect(limiter.size).toBe(2);
    // After a full refill window every bucket is idle and all are pruned.
    now += 60_000;
    limiter.take('d');
    expect(limiter.size).toBe(1);
  });

  it('prunes only fully refilled buckets', () => {
    let now = 0;
    const limiter = new TokenBucketLimiter(60, () => now);
    limiter.take('a');
    now += 999;
    expect(limiter.pruneIdle()).toBe(0);
    now += 1;
    expect(limiter.pruneIdle()).toBe(1);
  });
});

describe('classifyRequest', () => {
  it('maps routes to budgets', () => {
    expect(classifyRequest('GET', '/api/v1/series')).toBe('read');
    expect(classifyRequest('POST', '/api/v1/orders')).toBe('write');
    expect(classifyRequest('DELETE', '/api/v1/orders/x')).toBe('write');
    expect(classifyRequest('POST', '/api/v1/chain/utxos')).toBe('heavy');
    expect(classifyRequest('POST', '/api/v1/simulate')).toBe('heavy');
    expect(classifyRequest('GET', '/api/v1/simulate')).toBe('read');
    expect(classifyRequest('GET', '/index.html')).toBeNull();
    expect(classifyRequest('GET', '/docs/archive/x.pdf')).toBeNull();
  });
});

describe('ConnectionLimiter', () => {
  it('allows maxPerIp connections and frees a slot on close', () => {
    const limiter = new ConnectionLimiter(2);
    expect(limiter.tryOpen('ip')).toBe(true);
    expect(limiter.tryOpen('ip')).toBe(true);
    expect(limiter.tryOpen('ip')).toBe(false);
    expect(limiter.tryOpen('other')).toBe(true);
    limiter.close('ip');
    expect(limiter.openCount('ip')).toBe(1);
    expect(limiter.tryOpen('ip')).toBe(true);
  });

  it('is unlimited at 0', () => {
    const limiter = new ConnectionLimiter(0);
    for (let i = 0; i < 100; i += 1) expect(limiter.tryOpen('ip')).toBe(true);
  });
});

describe('clientIpFromHeaders', () => {
  const trustPrivate = (address: string) =>
    address.startsWith('10.') || address.startsWith('172.') || address === '127.0.0.1';

  it('uses the socket address when no proxy is trusted', () => {
    expect(clientIpFromHeaders('203.0.113.5', '1.2.3.4', () => false)).toBe('203.0.113.5');
  });

  it('ignores a forged X-Forwarded-For from an untrusted client', () => {
    expect(clientIpFromHeaders('203.0.113.5', '1.2.3.4', trustPrivate)).toBe('203.0.113.5');
  });

  it('walks back through trusted proxies to the first untrusted hop', () => {
    // client -> caddy (172.18.0.3) -> nginx (172.18.0.2) -> server; client forged 9.9.9.9.
    expect(
      clientIpFromHeaders('172.18.0.2', '9.9.9.9, 198.51.100.7, 172.18.0.3', trustPrivate),
    ).toBe('198.51.100.7');
  });
});

describe('config parsing', () => {
  it('parses TRUST_PROXY', () => {
    expect(parseTrustProxy(undefined)).toBe('loopback, linklocal, uniquelocal');
    expect(parseTrustProxy('true')).toBe(true);
    expect(parseTrustProxy('false')).toBe(false);
    expect(parseTrustProxy('2')).toBe(2);
    expect(parseTrustProxy('10.0.0.1')).toBe('10.0.0.1');
  });

  it('reads limits: default when unset or invalid, 0 disables', () => {
    expect(readLimit(undefined, 60)).toBe(60);
    expect(readLimit('abc', 60)).toBe(60);
    expect(readLimit('-5', 60)).toBe(60);
    expect(readLimit('0', 60)).toBe(0);
    expect(readLimit('120', 60)).toBe(120);
  });
});

describe('rate limit middleware over HTTP', () => {
  async function serve(trustProxy: boolean | string, writePerMinute: number, exemptIps: string[] = []) {
    const app = express();
    app.set('trust proxy', trustProxy);
    app.use(
      createRateLimitMiddleware(
        { readPerMinute: 0, writePerMinute, heavyPerMinute: 1, exemptIps },
        () => 0,
      ),
    );
    app.post('/api/v1/orders', (_req, res) => {
      res.json({ ok: true });
    });
    app.get('/api/v1/series', (_req, res) => {
      res.json({ ok: true });
    });
    const server = http.createServer(app);
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
    const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
    return { base, close: () => new Promise<void>((r) => server.close(() => r())) };
  }

  it('answers 429 with Retry-After once the write budget is spent', async () => {
    const { base, close } = await serve(false, 2);
    try {
      expect((await fetch(`${base}/api/v1/orders`, { method: 'POST' })).status).toBe(200);
      expect((await fetch(`${base}/api/v1/orders`, { method: 'POST' })).status).toBe(200);
      const limited = await fetch(`${base}/api/v1/orders`, { method: 'POST' });
      expect(limited.status).toBe(429);
      expect(limited.headers.get('retry-after')).toBe('30');
      expect(await limited.json()).toEqual({ error: 'Too many requests.', retryAfterSeconds: 30 });
      // A disabled class (reads = 0) is never limited.
      for (let i = 0; i < 5; i += 1) {
        expect((await fetch(`${base}/api/v1/series`)).status).toBe(200);
      }
    } finally {
      await close();
    }
  });

  it('limits per forwarded client when the proxy is trusted', async () => {
    const { base, close } = await serve('loopback', 1);
    try {
      const post = (ip: string) =>
        fetch(`${base}/api/v1/orders`, { method: 'POST', headers: { 'X-Forwarded-For': ip } });
      expect((await post('198.51.100.1')).status).toBe(200);
      expect((await post('198.51.100.1')).status).toBe(429);
      expect((await post('198.51.100.2')).status).toBe(200);
    } finally {
      await close();
    }
  });

  it('does not limit exempt addresses', async () => {
    const { base, close } = await serve(false, 1, ['127.0.0.1']);
    try {
      for (let i = 0; i < 5; i += 1) {
        expect((await fetch(`${base}/api/v1/orders`, { method: 'POST' })).status).toBe(200);
      }
    } finally {
      await close();
    }
  });
});
