import os from 'node:os';
import path from 'node:path';
import { ORACLE_CATALOG, type OraclePriceTick } from '@optn-hedge/shared';
import { describe, expect, it } from 'vitest';
import { loadServerConfig, type ServerConfig } from '../config.js';
import { runPreflight, type PreflightCheck, type PreflightDeps } from '../services/preflight.js';
import { TEST_FEE_CONFIG } from './fixtures.js';

const NOW = 1_800_000_000_000;
const oracle = ORACLE_CATALOG.find((entry) => entry.unitCode === 'USD')!;

const config = (changes: Partial<ServerConfig> = {}): ServerConfig => ({
  ...loadServerConfig(),
  bchNetwork: 'mainnet',
  feeConfig: TEST_FEE_CONFIG,
  optnOraclePublicKeys: [],
  electrumServers: ['a:50002', 'b:50002'],
  seriesUnitCodes: ['USD'],
  dataDir: path.join(os.tmpdir(), 'optn-preflight-test'),
  backupDir: path.join(os.tmpdir(), 'optn-preflight-backup'),
  settlementAutoBroadcast: true,
  maxOrderLots: 100,
  priceGuardMaxDeviationBps: 200,
  ...changes,
});

const chain = (height: number, clock = NOW / 1000 - 3_600) => ({
  getBlockHeight: async () => height,
  getMedianTimePast: async () => clock,
});

const deps = (changes: Partial<PreflightDeps> = {}): PreflightDeps => ({
  chains: [
    { server: 'a:50002', client: chain(900_000) },
    { server: 'b:50002', client: chain(900_002) },
  ],
  oracles: [{ ...oracle, endingTimestamp: NOW / 1000 + 400 * 86_400 }],
  latestTick: async () => ({ humanPrice: 400, messageTimestamp: NOW / 1000 - 30 }) as OraclePriceTick,
  fetchReference: async () => ({ price: 400, updatedAtMs: NOW }),
  engine: { clear: async () => ({}) as never },
  now: () => NOW,
  ...changes,
});

const level = (checks: PreflightCheck[], name: string): string | undefined =>
  checks.find((check) => check.name === name)?.level;

describe('preflight', () => {
  it('passes a complete deployment', async () => {
    const checks = await runPreflight(config(), deps());
    expect(checks.filter((check) => check.level !== 'ok')).toEqual([]);
  });

  it('never prints a fee address', async () => {
    const text = JSON.stringify(await runPreflight(config(), deps()));
    for (const { address } of TEST_FEE_CONFIG.recipients) expect(text).not.toContain(address.split(':')[1]);
  });

  it.each<[string, Partial<ServerConfig>, Partial<PreflightDeps>, string, string]>([
    ['no fee address', { feeConfig: { ...TEST_FEE_CONFIG, recipients: [] } }, {}, 'settlement fee', 'fail'],
    ['a mainnet fee address on chipnet', { bchNetwork: 'chipnet' }, {}, 'settlement fee', 'fail'],
    ['an OPTN settlement key', { optnOraclePublicKeys: ['02aa'] }, {}, 'settlement oracle', 'warn'],
    ['no engine', {}, { engine: null }, 'matching engine', 'fail'],
    ['no chain access', { electrumServers: null }, {}, 'chain access', 'fail'],
    ['one server', {}, { chains: [{ server: 'a', client: chain(1) }] }, 'chain redundancy', 'warn'],
    [
      'servers three blocks apart',
      {},
      { chains: [{ server: 'a', client: chain(900_000) }, { server: 'b', client: chain(900_003) }] },
      'chain agreement',
      'fail',
    ],
    ['a price 121 seconds old', {}, { latestTick: async () => tickAged(121) }, 'oracle USD price', 'fail'],
    ['a price Chainlink contradicts', {}, { fetchReference: async () => ({ price: 390, updatedAtMs: NOW }) }, 'Chainlink check', 'fail'],
    ['no Chainlink check', {}, { fetchReference: null }, 'Chainlink check', 'warn'],
    ['backups off', { backupDir: null }, {}, 'backups', 'fail'],
    ['an in-memory database', { dataDir: ':memory:' }, {}, 'database', 'fail'],
    ['an uncapped order size', { maxOrderLots: 101 }, {}, 'order size limit', 'warn'],
  ])('flags %s', async (_what, configChanges, depChanges, name, expected) => {
    expect(level(await runPreflight(config(configChanges), deps(depChanges)), name)).toBe(expected);
  });

  it('accepts a price at the age limit', async () => {
    const checks = await runPreflight(config(), deps({ latestTick: async () => tickAged(120) }));
    expect(level(checks, 'oracle USD price')).toBe('ok');
  });
});

function tickAged(seconds: number): OraclePriceTick {
  return { humanPrice: 400, messageTimestamp: NOW / 1000 - seconds } as OraclePriceTick;
}
