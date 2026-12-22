import fs from 'node:fs/promises';
import path from 'node:path';
import {
  getLatestSafeMaturityTimestamp,
  listSeriesIds,
  parseSeriesId,
  resolveActiveOptnHedgeRecipients,
  type ChainlinkPrice,
  type OracleCatalogEntry,
  type OraclePriceTick,
} from '@optn-hedge/shared';
import type { ServerConfig } from '../config.js';
import type { ChainClient } from './chainClient.js';
import type { MatchEngine } from './matchEngine.js';
import { MAX_START_TICK_AGE_PERIODS } from './orderbookService.js';
import { PriceGuard } from './priceGuard.js';

export type PreflightLevel = 'ok' | 'warn' | 'fail';

export interface PreflightCheck {
  name: string;
  level: PreflightLevel;
  detail: string;
}

export interface PreflightDeps {
  /** One client per configured Electrum server; an empty list means the network defaults. */
  chains: ReadonlyArray<{ server: string; client: Pick<ChainClient, 'getBlockHeight' | 'getMedianTimePast'> }>;
  /** Oracles contracts would lock to, in priority order. */
  oracles: ReadonlyArray<OracleCatalogEntry>;
  latestTick: (publicKey: string) => Promise<OraclePriceTick>;
  fetchReference: (() => Promise<ChainlinkPrice>) | null;
  engine: MatchEngine | null;
  now?: () => number;
}

/** Above this order size the server warns: the on-chain offer covenant has had no outside audit. */
const CANARY_MAX_LOTS = 100;
const MAX_HEIGHT_SPREAD = 2;
/** Median time past trails real time by about an hour; more means a server that is not in sync. */
const MAX_CLOCK_LAG_SECONDS = 4 * 3_600;

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/**
 * Checks a deployment before it takes real money: configuration, and every outside service it depends on.
 * It changes nothing and prints no addresses.
 */
export async function runPreflight(config: ServerConfig, deps: PreflightDeps): Promise<PreflightCheck[]> {
  const now = deps.now ?? Date.now;
  const checks: PreflightCheck[] = [];
  const add = (name: string, level: PreflightLevel, detail: string): void => {
    checks.push({ name, level, detail });
  };

  add('network', config.bchNetwork === 'mainnet' ? 'ok' : 'warn', config.bchNetwork);

  const recipients = resolveActiveOptnHedgeRecipients(config.feeConfig, false);
  const prefix = config.bchNetwork === 'chipnet' ? 'bchtest:' : 'bitcoincash:';
  if (recipients.length === 0) {
    add('settlement fee', 'fail', 'no OPTN_HEDGE_FEE_RECIPIENT_* address is set');
  } else if (recipients.some((recipient) => !recipient.address.startsWith(prefix))) {
    add('settlement fee', 'fail', `a recipient is not a ${prefix} address`);
  } else {
    add('settlement fee', 'ok', `${recipients.length} recipient(s) set`);
  }

  if (config.optnOraclePublicKeys.length === 0) {
    add('settlement oracle', 'ok', 'contracts lock to the public oracle key only');
  } else {
    add('settlement oracle', 'warn', 'OPTN_ORACLE_PUBLIC_KEYS is set: OPTN would sign settlement prices');
  }

  if (!deps.engine) {
    add('matching engine', 'fail', 'optn-match not found (build it or set OPTN_MATCH_BIN)');
  } else {
    try {
      await deps.engine.clear({
        seriesId: listSeriesIds(config.seriesUnitCodes)[0],
        openOracleSequence: 1,
        clearingOracleSequence: 2,
        clearingOracleTimestamp: 1,
        clearingOracleMessageHex: '00'.repeat(16),
        previousClearingPremiumBps: null,
        orders: [],
        cancels: [],
      });
      add('matching engine', 'ok', 'runs');
    } catch (error) {
      add('matching engine', 'fail', message(error));
    }
  }

  await checkChain(config, deps, now(), add);
  await checkPrices(config, deps, now(), add);

  if (config.dataDir === ':memory:') {
    add('database', 'fail', 'DATA_DIR is in memory; contracts would be forgotten on restart');
  } else {
    try {
      await fs.mkdir(config.dataDir, { recursive: true });
      const probe = path.join(config.dataDir, `.preflight-${process.pid}`);
      await fs.writeFile(probe, '');
      await fs.rm(probe);
      add('database', 'ok', 'DATA_DIR is writable');
    } catch (error) {
      add('database', 'fail', message(error));
    }
  }
  if (!config.backupDir) {
    add('backups', 'fail', 'BACKUP_DIR is off');
  } else if (path.resolve(config.backupDir).startsWith(path.resolve(config.dataDir) + path.sep)) {
    add('backups', 'warn', 'backups are on the same disk as the database; copy them to another machine');
  } else {
    add('backups', 'ok', `every ${Math.round(config.backupIntervalMs / 60_000)} minutes`);
  }

  add(
    'automatic settlement',
    config.settlementAutoBroadcast ? 'ok' : 'warn',
    config.settlementAutoBroadcast ? 'on' : 'SETTLEMENT_AUTO_BROADCAST is off; payouts need somebody to send them',
  );
  add(
    'order size limit',
    config.maxOrderLots <= CANARY_MAX_LOTS ? 'ok' : 'warn',
    `MAX_ORDER_LOTS is ${config.maxOrderLots}` +
      (config.maxOrderLots <= CANARY_MAX_LOTS
        ? ''
        : `; keep it at ${CANARY_MAX_LOTS} or less until the on-chain offer covenant has had an outside audit`),
  );
  return checks;
}

type Add = (name: string, level: PreflightLevel, detail: string) => void;

async function checkChain(config: ServerConfig, deps: PreflightDeps, nowMs: number, add: Add): Promise<void> {
  if (config.electrumServers === null || deps.chains.length === 0) {
    add('chain access', 'fail', 'ELECTRUM_SERVERS=none: funding would be taken on trust');
    return;
  }
  const heights: number[] = [];
  for (const { server, client } of deps.chains) {
    try {
      const [height, clock] = await Promise.all([client.getBlockHeight(), client.getMedianTimePast()]);
      heights.push(height);
      const lag = Math.floor(nowMs / 1000) - clock;
      add(
        `chain ${server}`,
        lag <= MAX_CLOCK_LAG_SECONDS ? 'ok' : 'warn',
        `height ${height}, median time ${Math.round(lag / 60)} minutes ago`,
      );
    } catch (error) {
      add(`chain ${server}`, 'fail', message(error));
    }
  }
  if (heights.length > 1 && Math.max(...heights) - Math.min(...heights) > MAX_HEIGHT_SPREAD) {
    add('chain agreement', 'fail', `servers report heights ${heights.join(', ')}`);
  }
  if (heights.length < 2) add('chain redundancy', 'warn', 'fewer than two Electrum servers answer');
}

async function checkPrices(config: ServerConfig, deps: PreflightDeps, nowMs: number, add: Add): Promise<void> {
  const longest = Math.max(
    ...listSeriesIds(config.seriesUnitCodes).map((id) => parseSeriesId(id).durationInSeconds),
  );
  const guard = new PriceGuard({
    fetchReference: deps.fetchReference,
    maxDeviationBps: config.priceGuardMaxDeviationBps,
    now: () => nowMs,
  });
  await guard.refresh();
  for (const unitCode of config.seriesUnitCodes) {
    const oracle = deps.oracles.find((entry) => entry.unitCode === unitCode);
    if (!oracle) {
      add(`oracle ${unitCode}`, 'fail', 'no oracle in the catalog');
      continue;
    }
    const safeUntil = getLatestSafeMaturityTimestamp(oracle);
    const lastStart = safeUntil - longest;
    add(
      `oracle ${unitCode} end date`,
      lastStart * 1000 > nowMs ? 'ok' : 'warn',
      `every series can open until ${new Date(lastStart * 1000).toISOString().slice(0, 10)}`,
    );
    let tick: OraclePriceTick;
    try {
      tick = await deps.latestTick(oracle.publicKey);
    } catch (error) {
      add(`oracle ${unitCode} price`, 'fail', message(error));
      continue;
    }
    const age = Math.round(nowMs / 1000 - tick.messageTimestamp);
    const fresh = age <= (MAX_START_TICK_AGE_PERIODS * oracle.attestationPeriodMs) / 1000;
    add(`oracle ${unitCode} price`, fresh ? 'ok' : 'fail', `${tick.humanPrice}, signed ${age} seconds ago`);
    if (unitCode !== 'USD') continue;
    const verdict = guard.check(unitCode, tick.humanPrice);
    const { referencePriceUsd, lastError, enabled } = guard.status(tick.humanPrice);
    if (!verdict.ok) add('Chainlink check', 'fail', verdict.reason);
    else if (verdict.status === 'agrees') add('Chainlink check', 'ok', `agrees (${referencePriceUsd})`);
    else add('Chainlink check', 'warn', enabled ? (lastError ?? 'the feed is out of date') : 'switched off');
  }
}
