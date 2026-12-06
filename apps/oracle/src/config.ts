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
    Number.parseInt(process.env.ORACLE_POLL_MS ?? '30000', 10) || 30_000;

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
  };
}
