import type { NextFunction, Request, Response } from 'express';

export interface TakeResult {
  allowed: boolean;
  /** Milliseconds until one more request would be allowed (0 when allowed). */
  retryAfterMs: number;
}

interface Bucket {
  tokens: number;
  updatedMs: number;
}

/**
 * Token bucket per key: up to `perMinute` requests in a burst, refilled
 * continuously at `perMinute` per 60 s. Memory is bounded by `maxKeys`; when
 * full, idle (fully refilled) buckets are dropped first, then the oldest.
 */
export class TokenBucketLimiter {
  private readonly buckets = new Map<string, Bucket>();
  private readonly refillPerMs: number;

  constructor(
    readonly perMinute: number,
    private readonly now: () => number = Date.now,
    private readonly maxKeys = 100_000,
  ) {
    if (!(perMinute > 0)) throw new Error('perMinute must be positive.');
    this.refillPerMs = perMinute / 60_000;
  }

  get size(): number {
    return this.buckets.size;
  }

  take(key: string): TakeResult {
    const now = this.now();
    let bucket = this.buckets.get(key);
    if (bucket) {
      bucket.tokens = Math.min(
        this.perMinute,
        bucket.tokens + (now - bucket.updatedMs) * this.refillPerMs,
      );
      bucket.updatedMs = now;
    } else {
      if (this.buckets.size >= this.maxKeys) this.evict();
      bucket = { tokens: this.perMinute, updatedMs: now };
      this.buckets.set(key, bucket);
    }
    if (bucket.tokens >= 1) {
      bucket.tokens -= 1;
      return { allowed: true, retryAfterMs: 0 };
    }
    return { allowed: false, retryAfterMs: Math.ceil((1 - bucket.tokens) / this.refillPerMs) };
  }

  /** Drops buckets that have refilled completely; they carry no state. */
  pruneIdle(): number {
    const now = this.now();
    let removed = 0;
    for (const [key, bucket] of this.buckets) {
      if (bucket.tokens + (now - bucket.updatedMs) * this.refillPerMs >= this.perMinute) {
        this.buckets.delete(key);
        removed += 1;
      }
    }
    return removed;
  }

  private evict(): void {
    if (this.pruneIdle() > 0) return;
    const oldest = this.buckets.keys().next();
    if (!oldest.done) this.buckets.delete(oldest.value);
  }
}

export type RateClass = 'read' | 'write' | 'heavy';

export interface RateLimitConfig {
  readPerMinute: number;
  writePerMinute: number;
  heavyPerMinute: number;
  /** Client IPs that are never limited (for example a co-located market-maker bot). */
  exemptIps: string[];
}

/** Endpoints that hit the chain or run simulations get the strict "heavy" budget. */
const HEAVY_ROUTES = new Set([
  'POST /api/v1/chain/utxos',
  'POST /api/v1/simulate',
  'POST /api/v1/onchain-offers',
  'POST /api/v1/onchain-offers/prepare',
]);
/** Take and submit look up every coin they spend. */
const HEAVY_OFFER_ROUTE = /^\/api\/v1\/onchain-offers\/[^/]+\/(take|submit)$/;

export function classifyRequest(method: string, path: string): RateClass | null {
  if (!path.startsWith('/api/')) return null;
  if (HEAVY_ROUTES.has(`${method} ${path}`)) return 'heavy';
  if (method === 'POST' && HEAVY_OFFER_ROUTE.test(path)) return 'heavy';
  if (method === 'GET' || method === 'HEAD' || method === 'OPTIONS') return 'read';
  return 'write';
}

/**
 * Express middleware: one limiter per class, keyed by client IP (`req.ip`,
 * which honours the app's `trust proxy` setting). A class with a limit of 0 is
 * not limited. Rejections get 429 with `Retry-After` in seconds.
 */
export function createRateLimitMiddleware(
  config: RateLimitConfig,
  now: () => number = Date.now,
): ((req: Request, res: Response, next: NextFunction) => void) & {
  limiters: Partial<Record<RateClass, TokenBucketLimiter>>;
} {
  const limiters: Partial<Record<RateClass, TokenBucketLimiter>> = {};
  if (config.readPerMinute > 0) limiters.read = new TokenBucketLimiter(config.readPerMinute, now);
  if (config.writePerMinute > 0) limiters.write = new TokenBucketLimiter(config.writePerMinute, now);
  if (config.heavyPerMinute > 0) limiters.heavy = new TokenBucketLimiter(config.heavyPerMinute, now);
  const exempt = new Set(config.exemptIps);

  const middleware = (req: Request, res: Response, next: NextFunction): void => {
    const rateClass = classifyRequest(req.method, req.path);
    const limiter = rateClass ? limiters[rateClass] : undefined;
    const ip = req.ip ?? 'unknown';
    if (!limiter || exempt.has(ip)) {
      next();
      return;
    }
    const result = limiter.take(ip);
    if (result.allowed) {
      next();
      return;
    }
    const retryAfterSeconds = Math.max(1, Math.ceil(result.retryAfterMs / 1000));
    res.setHeader('Retry-After', String(retryAfterSeconds));
    res.status(429).json({ error: 'Too many requests.', retryAfterSeconds });
  };
  return Object.assign(middleware, { limiters });
}

/**
 * Counts open WebSocket connections per client IP and refuses new ones past
 * `maxPerIp` (0 = unlimited).
 */
export class ConnectionLimiter {
  private readonly counts = new Map<string, number>();

  constructor(private readonly maxPerIp: number) {}

  tryOpen(ip: string): boolean {
    const current = this.counts.get(ip) ?? 0;
    if (this.maxPerIp > 0 && current >= this.maxPerIp) return false;
    this.counts.set(ip, current + 1);
    return true;
  }

  close(ip: string): void {
    const current = this.counts.get(ip) ?? 0;
    if (current <= 1) this.counts.delete(ip);
    else this.counts.set(ip, current - 1);
  }

  openCount(ip: string): number {
    return this.counts.get(ip) ?? 0;
  }
}

/**
 * Client IP of a raw request (WebSocket upgrade) using the same trust rule as
 * Express: walk from the socket address back through X-Forwarded-For while
 * each hop is a trusted proxy, and return the first untrusted address.
 */
export function clientIpFromHeaders(
  socketAddress: string | undefined,
  forwardedFor: string | string[] | undefined,
  trust: (address: string, hopIndex: number) => boolean,
): string {
  const header = Array.isArray(forwardedFor) ? forwardedFor.join(',') : (forwardedFor ?? '');
  const chain = [
    socketAddress ?? 'unknown',
    ...header
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean)
      .reverse(),
  ];
  let i = 0;
  while (i < chain.length - 1 && trust(chain[i], i)) i += 1;
  return chain[i];
}

/** TRUST_PROXY: `true`/`false`, a hop count, or a comma list (`loopback, uniquelocal, 10.0.0.1`). */
export function parseTrustProxy(value: string | undefined): boolean | number | string {
  const trimmed = value?.trim();
  if (!trimmed) return 'loopback, linklocal, uniquelocal';
  if (trimmed === 'true') return true;
  if (trimmed === 'false') return false;
  if (/^\d+$/.test(trimmed)) return Number(trimmed);
  return trimmed;
}
