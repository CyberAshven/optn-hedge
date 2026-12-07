import { DEFAULT_ORACLE_RELAY_URL } from '@optn-hedge/shared';

export type OracleServerMode = 'relay' | 'signer';

export interface OracleServerConfig {
  port: number;
  host: string;
  dataDir: string;
  mode: OracleServerMode;
  privateKeyWif: string | null;
  upstreamRelayUrl: string | null;
  pollIntervalMs: number;
  operatorName: string;
  operatorWebsite: string;
  attestationScaling: number;
  maxHistoryPerOracle: number;
  /** Unix seconds this oracle commits to keep signing until (metadata -5). Required in signer mode. */
  endingTimestamp: number | null;
  /** Public relay URL announced in metadata (-3). */
  publicRelayUrl: string | null;
  /** Only for a brand-new key: allow starting without a signer state file. */
  allowFreshStart: boolean;
  /** Relays checked at start-up for a higher message sequence under our key. */
  sequenceCheckUrls: string[];
  /** BNB Chain JSON-RPC URLs for the Chainlink BCH/USD input (empty disables it). */
  chainlinkRpcUrls: string[];
  /** Use GP's USD oracle (via upstreamRelayUrl) as one oracle-network input. */
  basketIncludeGpOracle: boolean;
  /** Include USDT books (converted with live USDT/USD). */
  basketIncludeStablecoins: boolean;
  /** BCHN JSON-RPC for the block-difficulty reference band (unset disables it). */
  bchnRpcUrl: string | null;
  bchnRpcUser: string | null;
  bchnRpcPassword: string | null;
  difficultyUsdPerMwh: number;
  difficultyRefreshMs: number;
}

function list(value: string | undefined, fallback: string): string[] {
  return (value ?? fallback)
    .split(',')
    .map((s) => s.trim().replace(/\/+$/, ''))
    .filter(Boolean);
}

export function loadOracleServerConfig(): OracleServerConfig {
  const port =
    Number.parseInt(process.env.ORACLE_PORT ?? process.env.PORT ?? '7080', 10) ||
    7080;
  const host = process.env.ORACLE_HOST ?? process.env.HOST ?? '0.0.0.0';
  const dataDir = process.env.ORACLE_DATA_DIR ?? './data/oracle';
  const privateKeyWif = process.env.OPTN_ORACLE_PRIVATE_KEY_WIF?.trim() || null;

  const explicitMode = process.env.ORACLE_MODE?.trim().toLowerCase();
  const mode: OracleServerMode =
    explicitMode === 'signer' || explicitMode === 'relay'
      ? explicitMode
      : privateKeyWif
        ? 'signer'
        : 'relay';

  const rawUpstream =
    process.env.UPSTREAM_ORACLE_RELAY_URL ?? DEFAULT_ORACLE_RELAY_URL;
  const upstreamRelayUrl = rawUpstream.trim()
    ? rawUpstream.trim().replace(/\/+$/, '')
    : null;

  const pollIntervalMs =
    Number.parseInt(process.env.ORACLE_POLL_MS ?? '60000', 10) || 60_000;

  const endingRaw = Number.parseInt(process.env.ORACLE_ENDING_TIMESTAMP ?? '', 10);

  return {
    port,
    host,
    dataDir,
    mode,
    privateKeyWif,
    upstreamRelayUrl,
    pollIntervalMs,
    operatorName: process.env.ORACLE_OPERATOR_NAME ?? 'OPTN Labs',
    operatorWebsite: process.env.ORACLE_OPERATOR_WEBSITE ?? 'https://optnhedge.com',
    attestationScaling:
      Number.parseInt(process.env.ORACLE_ATTESTATION_SCALING ?? '100', 10) || 100,
    maxHistoryPerOracle: 200,
    endingTimestamp: Number.isFinite(endingRaw) && endingRaw > 0 ? endingRaw : null,
    publicRelayUrl: process.env.ORACLE_PUBLIC_RELAY_URL?.trim() || null,
    allowFreshStart: process.env.ORACLE_SIGNER_ALLOW_FRESH_START === 'true',
    sequenceCheckUrls: list(process.env.ORACLE_SEQUENCE_CHECK_URLS, ''),
    chainlinkRpcUrls: list(process.env.CHAINLINK_BSC_RPC_URLS, 'https://bsc-dataseed.binance.org'),
    basketIncludeGpOracle: process.env.ORACLE_BASKET_INCLUDE_GP !== 'false',
    basketIncludeStablecoins: process.env.ORACLE_BASKET_INCLUDE_STABLECOINS !== 'false',
    bchnRpcUrl: process.env.BCHN_RPC_URL?.trim() || null,
    bchnRpcUser: process.env.BCHN_RPC_USER ?? null,
    bchnRpcPassword: process.env.BCHN_RPC_PASSWORD ?? null,
    difficultyUsdPerMwh: Number(process.env.DIFFICULTY_REF_USD_PER_MWH ?? '100') || 100,
    difficultyRefreshMs:
      Number.parseInt(process.env.DIFFICULTY_REF_REFRESH_MS ?? '600000', 10) || 600_000,
  };
}
