import {
  DEFAULT_ORACLE_RELAY_URL,
  ORACLE_CATALOG,
  USD_ORACLE_PUBLIC_KEY,
  getOracleByPublicKey,
  type OracleCatalogEntry,
  type OraclePriceTick,
} from '@optn-hedge/shared';

export interface ParsedPriceMessage {
  messageTimestamp: number;
  messageSequence: number;
  priceSequence: number;
  priceValue: number;
}

/**
 * Decode a 16-byte PriceOracle binary price message according to the
 * General Protocols PriceOracle Specification:
 *   0..3   uint32 LE  messageTimestamp
 *   4..7   uint32 LE  messageSequence
 *   8..11  int32  LE  priceSequence (> 0 for price messages)
 *   12..15 int32  LE  priceValue
 */
export function parsePriceMessageHex(hex: string): ParsedPriceMessage {
  const clean = hex.trim();
  if (!/^[0-9a-fA-F]{32}$/.test(clean)) {
    throw new Error(`Invalid 16-byte PriceOracle message hex: ${hex}`);
  }
  const buf = Buffer.from(clean, 'hex');
  const messageTimestamp = buf.readUInt32LE(0);
  const messageSequence = buf.readUInt32LE(4);
  const priceSequence = buf.readInt32LE(8);
  const priceValue = buf.readInt32LE(12);
  if (priceSequence <= 0) {
    throw new Error(
      `Expected positive priceSequence in price message, got ${priceSequence}`,
    );
  }
  if (priceValue <= 0) {
    throw new Error(`Expected positive priceValue, got ${priceValue}`);
  }
  return { messageTimestamp, messageSequence, priceSequence, priceValue };
}

interface RelayOracleMessageDto {
  message: string;
  publicKey: string;
  signature: string;
}

interface RelayOracleMessagesResponse {
  oracleMessages?: RelayOracleMessageDto[];
}

export class OracleService {
  private readonly relayUrl: string;
  private readonly cache = new Map<string, OraclePriceTick>();
  private pollTimer: NodeJS.Timeout | null = null;
  private onUpdate?: (ticks: OraclePriceTick[]) => void;

  constructor(
    relayUrl = DEFAULT_ORACLE_RELAY_URL,
    onUpdate?: (ticks: OraclePriceTick[]) => void,
  ) {
    this.relayUrl = relayUrl.replace(/\/+$/, '');
    this.onUpdate = onUpdate;
  }

  seedTick(tick: OraclePriceTick): void {
    this.cache.set(tick.publicKey.toLowerCase(), tick);
  }

  getCachedTick(publicKey: string): OraclePriceTick | undefined {
    return this.cache.get(publicKey.toLowerCase());
  }

  getAllCachedTicks(): OraclePriceTick[] {
    return Array.from(this.cache.values());
  }

  getBchUsdHumanPrice(): number | null {
    const tick = this.getCachedTick(USD_ORACLE_PUBLIC_KEY);
    return tick ? tick.humanPrice : null;
  }

  async fetchOracleMessages(
    publicKey: string,
    count = 2,
  ): Promise<RelayOracleMessageDto[]> {
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), 8_000);
    try {
      const url = `${this.relayUrl}/api/v1/oracleMessages?publicKey=${encodeURIComponent(
        publicKey,
      )}&count=${count}`;
      const res = await fetch(url, { signal: controller.signal });
      if (!res.ok) {
        throw new Error(`Oracle relay HTTP ${res.status} for ${publicKey}`);
      }
      const data = (await res.json()) as RelayOracleMessagesResponse;
      return data.oracleMessages ?? [];
    } finally {
      clearTimeout(timeout);
    }
  }

  async fetchLatestTick(
    entry: OracleCatalogEntry,
  ): Promise<OraclePriceTick | undefined> {
    const msgs = await this.fetchOracleMessages(entry.publicKey, 2);
    if (msgs.length === 0) return undefined;

    const latest = msgs[0];
    const parsed = parsePriceMessageHex(latest.message);
    const tick: OraclePriceTick = {
      publicKey: entry.publicKey,
      unitCode: entry.unitCode,
      unitName: entry.unitName,
      pairLabel: entry.pairLabel,
      attestationScaling: entry.attestationScaling,
      messageTimestamp: parsed.messageTimestamp,
      messageSequence: parsed.messageSequence,
      priceSequence: parsed.priceSequence,
      priceValue: parsed.priceValue,
      humanPrice: parsed.priceValue / entry.attestationScaling,
      rawMessageHex: latest.message,
      signatureHex: latest.signature,
      previousMessageHex: msgs[1]?.message,
      previousSignatureHex: msgs[1]?.signature,
      fetchedAtMs: Date.now(),
    };
    this.seedTick(tick);
    return tick;
  }

  async getOrFetchLatestTick(publicKey: string): Promise<OraclePriceTick> {
    const cached = this.getCachedTick(publicKey);
    if (cached && Date.now() - cached.fetchedAtMs < 20_000) {
      return cached;
    }
    const entry = getOracleByPublicKey(publicKey);
    if (!entry) {
      if (cached) return cached;
      throw new Error(`Unsupported oracle public key: ${publicKey}`);
    }
    try {
      const fresh = await this.fetchLatestTick(entry);
      if (fresh) return fresh;
    } catch (error) {
      if (cached) return cached;
      throw error;
    }
    if (cached) return cached;
    throw new Error(`No oracle messages available for ${entry.unitCode}`);
  }

  async refreshAll(): Promise<OraclePriceTick[]> {
    const results = await Promise.allSettled(
      ORACLE_CATALOG.map((entry) => this.fetchLatestTick(entry)),
    );
    const ticks: OraclePriceTick[] = [];
    for (const r of results) {
      if (r.status === 'fulfilled' && r.value) {
        ticks.push(r.value);
      }
    }
    const all = this.getAllCachedTicks();
    if (this.onUpdate && all.length > 0) {
      this.onUpdate(all);
    }
    return ticks;
  }

  startPolling(intervalMs: number): void {
    if (this.pollTimer) return;
    void this.refreshAll().catch(() => undefined);
    this.pollTimer = setInterval(() => {
      void this.refreshAll().catch(() => undefined);
    }, intervalMs);
  }

  stopPolling(): void {
    if (this.pollTimer) {
      clearInterval(this.pollTimer);
      this.pollTimer = null;
    }
  }
}
