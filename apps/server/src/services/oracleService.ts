import { hexToBin } from '@bitauth/libauth';
import { OracleData } from '@generalprotocols/price-oracle';
import {
  DEFAULT_ORACLE_RELAY_URL,
  ORACLE_CATALOG,
  USD_ORACLE_PUBLIC_KEY,
  getOracleByPublicKey,
  type OracleCatalogEntry,
  type OraclePriceTick,
  type OracleRelayStatusDto,
} from '@optn-hedge/shared';

export interface ParsedPriceMessage {
  messageTimestamp: number;
  messageSequence: number;
  priceSequence: number;
  priceValue: number;
}

/**
 * Decode a 16-byte PriceOracle binary price message according to the
 * PriceOracle Specification:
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

/**
 * Relays are untrusted mirrors: every message must carry a valid signature
 * from the oracle key the caller asked for. Returns only verified messages.
 */
export async function filterVerifiedOracleMessages(
  publicKey: string,
  messages: ReadonlyArray<RelayOracleMessageDto>,
): Promise<RelayOracleMessageDto[]> {
  if (!/^(02|03)[0-9a-fA-F]{64}$/.test(publicKey.trim())) {
    throw new Error(`Invalid oracle public key: ${publicKey}`);
  }
  const publicKeyBin = hexToBin(publicKey.trim());
  const verified: RelayOracleMessageDto[] = [];
  for (const item of messages) {
    if (
      typeof item?.message !== 'string' ||
      typeof item?.signature !== 'string' ||
      !/^[0-9a-fA-F]+$/.test(item.message) ||
      !/^[0-9a-fA-F]{128}$/.test(item.signature)
    ) {
      continue;
    }
    let ok = false;
    try {
      ok = await OracleData.verifyMessageSignature(
        hexToBin(item.message),
        hexToBin(item.signature),
        publicKeyBin,
      );
    } catch {
      ok = false;
    }
    if (ok) {
      verified.push({ ...item, publicKey: publicKey.trim().toLowerCase() });
    }
  }
  return verified;
}

interface RelayOracleMessagesResponse {
  oracleMessages?: RelayOracleMessageDto[];
}

export interface OracleRelayOptions {
  /** Self-hosted OPTN Price Oracle URL tried first when configured. */
  primaryUrl?: string | null;
  /** OPTN backup oracle relay, tried after primary and before fallback. */
  backupUrl?: string | null;
  /** Automatic fallback relay URL used whenever primary is unset or unreachable. */
  fallbackUrl?: string | null;
  /** Per-request timeout in milliseconds (default 5000ms). */
  timeoutMs?: number;
  /** Oracles to poll, in priority order (default: GP catalog). */
  catalog?: ReadonlyArray<OracleCatalogEntry>;
}

function normalizeUrl(url: string | null | undefined): string | null {
  const trimmed = url?.trim();
  if (!trimmed) return null;
  return trimmed.replace(/\/+$/, '');
}

export class OracleService {
  private readonly primaryUrl: string | null;
  private readonly fallbackUrl: string | null;
  private readonly backupUrl: string | null;
  private readonly timeoutMs: number;
  private readonly cache = new Map<string, OraclePriceTick>();
  private readonly catalog: ReadonlyArray<OracleCatalogEntry>;
  private pollTimer: NodeJS.Timeout | null = null;
  private onUpdate?: (ticks: OraclePriceTick[]) => void;

  private activeSource: 'primary' | 'backup' | 'fallback' | 'none' = 'none';
  private primaryHealthy = false;
  private fallbackHealthy = false;
  private lastFailoverAt: number | null = null;
  private lastError: string | null = null;

  constructor(
    relayConfig: string | OracleRelayOptions = {
      primaryUrl: null,
      fallbackUrl: DEFAULT_ORACLE_RELAY_URL,
    },
    onUpdate?: (ticks: OraclePriceTick[]) => void,
  ) {
    if (typeof relayConfig === 'string') {
      this.primaryUrl = null;
      this.fallbackUrl = normalizeUrl(relayConfig);
      this.timeoutMs = 5_000;
    } else {
      this.primaryUrl = normalizeUrl(relayConfig.primaryUrl);
      this.fallbackUrl = normalizeUrl(
        relayConfig.fallbackUrl !== undefined
          ? relayConfig.fallbackUrl
          : DEFAULT_ORACLE_RELAY_URL,
      );
      this.timeoutMs = relayConfig.timeoutMs ?? 5_000;
    }
    this.catalog =
      (typeof relayConfig === 'string' ? undefined : relayConfig.catalog) ?? ORACLE_CATALOG;
    this.backupUrl =
      typeof relayConfig === 'string' ? null : normalizeUrl(relayConfig.backupUrl);
    this.onUpdate = onUpdate;
  }

  getRelayStatus(): OracleRelayStatusDto {
    return {
      primaryUrl: this.primaryUrl,
      fallbackUrl: this.fallbackUrl,
      activeSource: this.activeSource,
      primaryHealthy: this.primaryHealthy,
      fallbackHealthy: this.fallbackHealthy,
      lastFailoverAt: this.lastFailoverAt,
      lastError: this.lastError,
    };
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

  private async fetchFromRelay(
    baseUrl: string,
    publicKey: string,
    count: number,
  ): Promise<RelayOracleMessageDto[]> {
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), this.timeoutMs);
    try {
      const url = `${baseUrl}/api/v1/oracleMessages?publicKey=${encodeURIComponent(
        publicKey,
      )}&count=${count}`;
      const res = await fetch(url, { signal: controller.signal });
      if (!res.ok) {
        throw new Error(`Oracle relay HTTP ${res.status} (${baseUrl})`);
      }
      const data = (await res.json()) as RelayOracleMessagesResponse;
      const raw = data.oracleMessages ?? [];
      const verified = await filterVerifiedOracleMessages(publicKey, raw);
      if (raw.length > 0 && verified.length === 0) {
        throw new Error(
          `Oracle relay ${baseUrl} returned messages with invalid signatures for ${publicKey}`,
        );
      }
      return verified;
    } finally {
      clearTimeout(timeout);
    }
  }

  async fetchOracleMessages(
    publicKey: string,
    count = 2,
  ): Promise<RelayOracleMessageDto[]> {
    let primaryErr: string | null = null;

    if (this.primaryUrl) {
      try {
        const messages = await this.fetchFromRelay(
          this.primaryUrl,
          publicKey,
          count,
        );
        if (messages.length > 0) {
          this.primaryHealthy = true;
          this.activeSource = 'primary';
          this.lastError = null;
          return messages;
        }
        primaryErr = `Primary oracle returned 0 messages for ${publicKey}`;
      } catch (error) {
        primaryErr = error instanceof Error ? error.message : String(error);
      }
      this.primaryHealthy = false;
    }

    // OPTN backup oracle host: serves the backup key (and mirrors), tried before GP.
    if (this.backupUrl) {
      try {
        const messages = await this.fetchFromRelay(this.backupUrl, publicKey, count);
        if (messages.length > 0) {
          this.activeSource = 'backup';
          if (primaryErr) this.lastFailoverAt = Date.now();
          this.lastError = primaryErr;
          return messages;
        }
      } catch (error) {
        const backupErr = error instanceof Error ? error.message : String(error);
        primaryErr = primaryErr ? `${primaryErr}; backup: ${backupErr}` : backupErr;
      }
    }

    if (this.fallbackUrl) {
      try {
        const messages = await this.fetchFromRelay(
          this.fallbackUrl,
          publicKey,
          count,
        );
        this.fallbackHealthy = true;
        this.activeSource = 'fallback';
        if (primaryErr) {
          this.lastFailoverAt = Date.now();
          this.lastError = primaryErr;
        } else {
          this.lastError = null;
        }
        return messages;
      } catch (error) {
        this.fallbackHealthy = false;
        const fallbackErr =
          error instanceof Error ? error.message : String(error);
        this.lastError = primaryErr
          ? `Primary failed (${primaryErr}); fallback failed (${fallbackErr})`
          : fallbackErr;
        this.activeSource = 'none';
        throw new Error(this.lastError);
      }
    }

    this.activeSource = 'none';
    this.lastError = primaryErr ?? 'No oracle relay URL configured.';
    throw new Error(this.lastError);
  }

  async fetchLatestTick(
    entry: OracleCatalogEntry,
  ): Promise<OraclePriceTick | undefined> {
    const msgs = await this.fetchOracleMessages(entry.publicKey, 2);
    if (msgs.length === 0) return undefined;

    const latest = msgs[0];
    const parsed = parsePriceMessageHex(latest.message);
    // The v0.12 payout path needs the message whose priceSequence is exactly one lower.
    let previous: RelayOracleMessageDto | undefined;
    if (msgs[1]) {
      try {
        const prevParsed = parsePriceMessageHex(msgs[1].message);
        if (prevParsed.priceSequence === parsed.priceSequence - 1) {
          previous = msgs[1];
        }
      } catch {
        previous = undefined;
      }
    }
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
      previousMessageHex: previous?.message,
      previousSignatureHex: previous?.signature,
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
    const entry =
      this.catalog.find((e) => e.publicKey.toLowerCase() === publicKey.trim().toLowerCase()) ??
      getOracleByPublicKey(publicKey);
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
      this.catalog.map((entry) => this.fetchLatestTick(entry)),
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
