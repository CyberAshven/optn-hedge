import path from 'node:path';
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
  /** Automatic fallback Price Oracle relay URL when primary is unset or unreachable. */
  fallbackOracleRelayUrl: string | null;
  oraclePollMs: number;
  settlementPollMs: number;
  settlementAutoBroadcast: boolean;
  electrumServers: string[];
  docsArchiveDir: string;
  webDistDir: string;
  feeConfig: OptnHedgeFeeConfig;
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
  const settlementAutoBroadcast =
    process.env.SETTLEMENT_AUTO_BROADCAST === 'true';
  const electrumServers = (
    process.env.ELECTRUM_SERVERS ??
    'fulcrum.greyh.at:50002,bch.imaginary.cash:50002'
  )
    .split(',')
    .map((s) => s.trim())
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
    fallbackOracleRelayUrl,
    oraclePollMs,
    settlementPollMs,
    settlementAutoBroadcast,
    electrumServers,
    docsArchiveDir: path.join(repoRoot, 'docs', 'archive'),
    webDistDir: path.join(repoRoot, 'apps', 'web', 'dist'),
    feeConfig: resolveOptnHedgeFeeConfig(undefined, true),
  };
}
