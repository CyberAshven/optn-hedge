import path from 'node:path';
import type { BchNetwork } from './services/chainClient.js';
import { findMatchEngineBinary } from './services/matchEngine.js';
import { parseTrustProxy, type RateLimitConfig } from './services/rateLimiter.js';
import {
  DEFAULT_ORACLE_RELAY_URL,
  resolveOptnHedgeFeeConfig,
  type OptnHedgeFeeConfig,
} from '@optn-hedge/shared';

export interface ServerConfig {
  port: number;
  host: string;
  dataDir: string;
  serveWebDist: boolean;
  /** Optional self-hosted OPTN Price Oracle URL tried first. */
  primaryOracleRelayUrl: string | null;
  /** OPTN backup oracle relay, tried after primary and before the GP fallback. */
  backupOracleRelayUrl: string | null;
  /** Automatic fallback Price Oracle relay URL when primary is unset or unreachable. */
  fallbackOracleRelayUrl: string | null;
  /** OPTN BCH/USD oracle keys in priority order (primary, backup...). */
  optnOraclePublicKeys: string[];
  optnOracleEndingTimestamp: number | null;
  oraclePollMs: number;
  settlementPollMs: number;
  settlementAutoBroadcast: boolean;
  /** How long an unfunded contract keeps being polled for its funding tx. */
  fundingWatchMs: number;
  bchNetwork: BchNetwork;
  /** `host:port[:scheme]` list; empty = CashScript defaults for the network; null = chain access disabled. */
  electrumServers: string[] | null;
  /** Path of the optn-match binary; null when none was found (batch auction off). */
  matchEngineBinary: string | null;
  /** Oracle currencies that get standard series. */
  seriesUnitCodes: string[];
  fundingInputsWindowMs: number;
  fundingSigningWindowMs: number;
  /** How long a mutual early close proposal stays open for the counterparty. */
  mutualCloseWindowMs: number;
  fundingMaxPriceMoveBps: number;
  /** Largest order or on-chain offer accepted, in lots. */
  maxOrderLots: number;
  /** How often on-chain offers are checked against the chain. */
  onchainOfferPollMs: number;
  /** BNB Chain JSON-RPC URLs for the Chainlink BCH/USD start-price check; empty disables it. */
  chainlinkRpcUrls: string[];
  /** Oracle start prices further than this from Chainlink open no contracts. */
  priceGuardMaxDeviationBps: number;
  docsArchiveDir: string;
  webDistDir: string;
  feeConfig: OptnHedgeFeeConfig;
  /** Directory for scheduled database backups; null disables them. */
  backupDir: string | null;
  backupIntervalMs: number;
  /** Number of backup files kept; older ones are deleted. */
  backupKeep: number;
  /** Express `trust proxy` value; decides which X-Forwarded-For hop is the client. */
  trustProxy: boolean | number | string;
  rateLimit: RateLimitConfig;
  /** Open WebSocket connections allowed per client IP (0 = unlimited). */
  wsMaxPerIp: number;
}

function normalizeOptionalUrl(value: string | undefined): string | null {
  const trimmed = value?.trim();
  if (!trimmed) return null;
  return trimmed.replace(/\/+$/, '');
}

export function loadServerConfig(): ServerConfig {
  const port = Number.parseInt(process.env.PORT ?? '8080', 10) || 8080;
  const host = process.env.HOST ?? '0.0.0.0';
  const dataDir = process.env.DATA_DIR ?? './data';
  const serveWebDist = process.env.SERVE_WEB_DIST === 'true';
  const primaryOracleRelayUrl = normalizeOptionalUrl(
    process.env.PRIMARY_ORACLE_RELAY_URL,
  );
  const fallbackOracleRelayUrl = normalizeOptionalUrl(
    process.env.FALLBACK_ORACLE_RELAY_URL ??
      process.env.ORACLE_RELAY_URL ??
      DEFAULT_ORACLE_RELAY_URL,
  );
  const oraclePollMs =
    Number.parseInt(process.env.ORACLE_POLL_MS ?? '30000', 10) || 30_000;
  const settlementPollMs =
    Number.parseInt(process.env.SETTLEMENT_POLL_MS ?? '60000', 10) || 60_000;
  // Settlement is permissionless and the covenant fixes both payouts, so
  // broadcasting is on unless explicitly disabled.
  const settlementAutoBroadcast =
    process.env.SETTLEMENT_AUTO_BROADCAST !== 'false';
  const fundingWatchMs =
    Number.parseInt(process.env.FUNDING_WATCH_MS ?? '', 10) || 24 * 60 * 60 * 1000;
  const networkEnv = (process.env.BCH_NETWORK ?? 'mainnet').trim().toLowerCase();
  if (networkEnv !== 'mainnet' && networkEnv !== 'chipnet') {
    throw new Error(`BCH_NETWORK must be mainnet or chipnet, got "${networkEnv}".`);
  }
  const bchNetwork: BchNetwork = networkEnv;
  const electrumEnv = process.env.ELECTRUM_SERVERS?.trim();
  const electrumServers =
    electrumEnv === 'none'
      ? null
      : (electrumEnv ??
          (bchNetwork === 'mainnet' ? 'fulcrum.greyh.at:50002,bch.imaginary.cash:50002' : ''))
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean);

  const seriesUnitCodes = (process.env.SERIES_UNITS ?? 'USD')
    .split(',')
    .map((s) => s.trim().toUpperCase())
    .filter(Boolean);

  const repoRoot = path.resolve(
    path.dirname(new URL(import.meta.url).pathname),
    '../../..',
  );

  return {
    port,
    host,
    dataDir,
    serveWebDist,
    primaryOracleRelayUrl,
    backupOracleRelayUrl: normalizeOptionalUrl(process.env.BACKUP_ORACLE_RELAY_URL),
    optnOraclePublicKeys: (process.env.OPTN_ORACLE_PUBLIC_KEYS ?? '')
      .split(',')
      .map((k) => k.trim())
      .filter(Boolean),
    optnOracleEndingTimestamp:
      Number.parseInt(process.env.OPTN_ORACLE_ENDING_TIMESTAMP ?? '', 10) || null,
    fallbackOracleRelayUrl,
    oraclePollMs,
    settlementPollMs,
    settlementAutoBroadcast,
    fundingWatchMs,
    bchNetwork,
    electrumServers,
    matchEngineBinary: findMatchEngineBinary([
      process.env.OPTN_MATCH_BIN ?? '',
      path.join(repoRoot, 'target', 'release', 'optn-match'),
      '/usr/local/bin/optn-match',
    ]),
    seriesUnitCodes,
    fundingInputsWindowMs:
      Number.parseInt(process.env.FUNDING_INPUTS_WINDOW_MS ?? '', 10) || 10 * 60_000,
    fundingSigningWindowMs:
      Number.parseInt(process.env.FUNDING_SIGNING_WINDOW_MS ?? '', 10) || 120_000,
    mutualCloseWindowMs:
      Number.parseInt(process.env.MUTUAL_CLOSE_WINDOW_MS ?? '', 10) || 30 * 60_000,
    fundingMaxPriceMoveBps:
      Number.parseInt(process.env.FUNDING_MAX_PRICE_MOVE_BPS ?? '', 10) || 100,
    maxOrderLots: Number.parseInt(process.env.MAX_ORDER_LOTS ?? '', 10) || 100_000,
    onchainOfferPollMs: Number.parseInt(process.env.ONCHAIN_OFFER_POLL_MS ?? '', 10) || 30_000,
    chainlinkRpcUrls: parseRpcUrls(process.env.CHAINLINK_BSC_RPC_URLS),
    priceGuardMaxDeviationBps:
      Number.parseInt(process.env.PRICE_GUARD_MAX_DEVIATION_BPS ?? '', 10) || 200,
    docsArchiveDir: path.join(repoRoot, 'docs', 'archive'),
    webDistDir: path.join(repoRoot, 'apps', 'web', 'dist'),
    feeConfig: resolveOptnHedgeFeeConfig(undefined, true),
    backupDir: resolveBackupDir(process.env.BACKUP_DIR, dataDir),
    backupIntervalMs:
      Number.parseInt(process.env.BACKUP_INTERVAL_MS ?? '', 10) || 6 * 60 * 60_000,
    backupKeep: Math.max(1, Number.parseInt(process.env.BACKUP_KEEP ?? '', 10) || 28),
    trustProxy: parseTrustProxy(process.env.TRUST_PROXY),
    rateLimit: {
      readPerMinute: readLimit(process.env.RATE_LIMIT_READ_PER_MIN, 600),
      writePerMinute: readLimit(process.env.RATE_LIMIT_WRITE_PER_MIN, 60),
      heavyPerMinute: readLimit(process.env.RATE_LIMIT_HEAVY_PER_MIN, 30),
      exemptIps: (process.env.RATE_LIMIT_EXEMPT_IPS ?? '')
        .split(',')
        .map((ip) => ip.trim())
        .filter(Boolean),
    },
    wsMaxPerIp: readLimit(process.env.WS_MAX_PER_IP, 20),
  };
}

const DEFAULT_CHAINLINK_RPC_URLS = 'https://bsc-dataseed.binance.org,https://bsc-rpc.publicnode.com';

/** Comma-separated URLs; unset gives the public defaults, `off` an empty list. */
export function parseRpcUrls(value: string | undefined): string[] {
  const text = value?.trim() || DEFAULT_CHAINLINK_RPC_URLS;
  if (text.toLowerCase() === 'off') return [];
  return text
    .split(',')
    .map((url) => url.trim())
    .filter(Boolean);
}

/** Non-negative integer from env; unset or invalid gives the default, `0` disables. */
export function readLimit(value: string | undefined, fallback: number): number {
  const trimmed = value?.trim();
  if (!trimmed || !/^\d+$/.test(trimmed)) return fallback;
  return Number(trimmed);
}

/** BACKUP_DIR unset: `<DATA_DIR>/backups`; `off`: disabled; otherwise that path. */
export function resolveBackupDir(value: string | undefined, dataDir: string): string | null {
  const trimmed = value?.trim();
  if (trimmed?.toLowerCase() === 'off') return null;
  if (trimmed) return path.resolve(trimmed);
  if (dataDir === ':memory:') return null;
  return path.join(path.resolve(dataDir), 'backups');
}
