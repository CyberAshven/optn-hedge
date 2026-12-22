import { CHAINLINK_BSC_HEARTBEAT_MS, type ChainlinkPrice, type PriceGuardStatusDto } from '@optn-hedge/shared';

export interface PriceGuardOptions {
  /** Reads the independent BCH/USD reference (Chainlink); null switches the guard off. */
  fetchReference: (() => Promise<ChainlinkPrice>) | null;
  maxDeviationBps: number;
  /** A reference older than this is not used. */
  maxAgeMs?: number;
  now?: () => number;
}

export type PriceVerdict =
  | { ok: true; status: 'agrees' | 'unverified' }
  | { ok: false; status: 'deviates'; reason: string };

/**
 * Compares the settlement oracle's price with an independent feed before a contract starts on it. A price
 * that is off by more than the limit starts nothing. A missing reference does not stop trading: the guard is
 * a second opinion on start prices and has no say in settlement, which the covenant fixes.
 */
export class PriceGuard {
  private readonly fetchReference: (() => Promise<ChainlinkPrice>) | null;
  private readonly maxDeviationBps: number;
  private readonly maxAgeMs: number;
  private readonly now: () => number;
  private reference: ChainlinkPrice | null = null;
  private lastError: string | null = null;
  private timer: NodeJS.Timeout | null = null;

  constructor(options: PriceGuardOptions) {
    this.fetchReference = options.fetchReference;
    this.maxDeviationBps = options.maxDeviationBps;
    this.maxAgeMs = options.maxAgeMs ?? CHAINLINK_BSC_HEARTBEAT_MS + 120_000;
    this.now = options.now ?? Date.now;
  }

  async refresh(): Promise<void> {
    if (!this.fetchReference) return;
    try {
      this.reference = await this.fetchReference();
      this.lastError = null;
    } catch (error) {
      this.lastError = error instanceof Error ? error.message : String(error);
    }
  }

  private freshReference(): ChainlinkPrice | null {
    if (!this.reference) return null;
    return this.now() - this.reference.updatedAtMs <= this.maxAgeMs ? this.reference : null;
  }

  /** `humanPrice` is BCH in units of `unitCode`; only USD has a reference. */
  check(unitCode: string, humanPrice: number): PriceVerdict {
    const reference = unitCode === 'USD' ? this.freshReference() : null;
    if (!reference) return { ok: true, status: 'unverified' };
    const deviationBps = (Math.abs(humanPrice - reference.price) / reference.price) * 10_000;
    if (deviationBps <= this.maxDeviationBps) return { ok: true, status: 'agrees' };
    return {
      ok: false,
      status: 'deviates',
      reason:
        `the oracle price ${humanPrice.toFixed(2)} USD is ${(deviationBps / 100).toFixed(1)}% away from ` +
        `Chainlink's ${reference.price.toFixed(2)} USD (limit ${this.maxDeviationBps / 100}%)`,
    };
  }

  status(oracleUsdPrice: number | null): PriceGuardStatusDto {
    const reference = this.freshReference();
    return {
      enabled: this.fetchReference !== null,
      status:
        oracleUsdPrice === null ? 'unverified' : this.check('USD', oracleUsdPrice).status,
      referencePriceUsd: reference?.price ?? null,
      referenceUpdatedAtMs: reference?.updatedAtMs ?? null,
      maxDeviationBps: this.maxDeviationBps,
      lastError: this.lastError,
    };
  }

  start(intervalMs = 60_000): void {
    if (this.timer || !this.fetchReference) return;
    void this.refresh();
    this.timer = setInterval(() => void this.refresh(), intervalMs);
    this.timer.unref();
  }

  stop(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }
}
