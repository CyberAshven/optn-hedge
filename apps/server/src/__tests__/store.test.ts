import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { afterEach, describe, expect, it } from 'vitest';
import type { BatchRecord, MatchedContract, SeriesOrder } from '@optn-hedge/shared';
import {
  DATABASE_FILE_NAME,
  LEGACY_JSON_FILE_NAME,
  MAX_STORED_BATCHES,
  StateStore,
  type SeriesAuctionState,
  type StoredOnchainOffer,
  type StoredOfferRecord,
} from '../store.js';
import { resolveBackupDir } from '../config.js';
import { BackupScheduler, backupFileName, pruneBackups } from '../services/backupScheduler.js';

const dirs: string[] = [];
const stores: StateStore[] = [];

function tempDir(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'optn-store-'));
  dirs.push(dir);
  return dir;
}

async function openStore(dataDir: string): Promise<StateStore> {
  const store = new StateStore(dataDir);
  await store.init();
  stores.push(store);
  return store;
}

afterEach(() => {
  for (const store of stores.splice(0)) store.close();
  for (const dir of dirs.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

const contract = (address: string, status = 'awaiting_funding'): MatchedContract =>
  ({ contractAddress: address, status, createdAt: 1 }) as unknown as MatchedContract;
const order = (id: string): SeriesOrder => ({ id, seriesId: 's1' }) as unknown as SeriesOrder;
const offer = (id: string): StoredOfferRecord =>
  ({ id, cancelToken: 't' }) as unknown as StoredOfferRecord;
const batch = (n: number): BatchRecord => ({ batchId: `b${n}` }) as unknown as BatchRecord;
const series = (seriesId: string, seq: number): SeriesAuctionState => ({
  seriesId,
  oraclePublicKey: '02aa',
  openOracleSequence: seq,
  previousClearingPremiumBps: null,
  lastClearedAtMs: null,
});

describe('StateStore (SQLite)', () => {
  it('adds the on-chain offer table to a version 1 database and keeps its records', async () => {
    const dir = tempDir();
    const a = await openStore(dir);
    await a.saveContract(contract('c1'));
    a.close();
    const raw = new DatabaseSync(path.join(dir, DATABASE_FILE_NAME));
    raw.exec('DROP TABLE onchain_offers; PRAGMA user_version = 1;');
    raw.close();

    const b = await openStore(dir);
    expect(b.getContracts()).toHaveLength(1);
    expect(b.getOnchainOffers()).toEqual([]);
    const posted = { id: 'tx:0', status: 'open', pendingSpends: [] } as unknown as StoredOnchainOffer;
    await b.saveOnchainOffers([posted], [contract('c2')]);
    b.close();
    const c = await openStore(dir);
    expect(c.getOnchainOffer('tx:0')).toEqual(posted);
    expect(c.getContract('c2')).toBeDefined();
  });

  it('keeps every kind of record across a restart', async () => {
    const dir = tempDir();
    const a = await openStore(dir);
    await a.saveOffer(offer('o1'));
    await a.saveContract(contract('c1'));
    await a.saveOrders([order('r1'), order('r2')]);
    await a.saveSeriesState(series('s1', 7));
    a.recordFundingOutcome('02bb', 'completed');
    a.recordFundingOutcome('02bb', 'default');
    expect(a.takeOrderSeq()).toBe(1);
    expect(a.takeOrderSeq()).toBe(2);
    await a.commitBatch({
      batch: batch(1),
      orders: [order('r3')],
      contracts: [contract('c2')],
      seriesState: series('s1', 8),
    });
    a.close();

    const b = await openStore(dir);
    expect(b.getOffer('o1')?.cancelToken).toBe('t');
    expect(b.getContracts().map((c) => c.contractAddress).sort()).toEqual(['c1', 'c2']);
    expect(b.getOrders().map((o) => o.id).sort()).toEqual(['r1', 'r2', 'r3']);
    expect(b.getSeriesState('s1')?.openOracleSequence).toBe(8);
    expect(b.getReputation('02bb')).toEqual({
      publicKey: '02bb',
      fundingsCompleted: 1,
      fundingDefaults: 1,
    });
    expect(b.getBatches()).toHaveLength(1);
    // The sequence continues; it is never handed out twice after a restart.
    expect(b.takeOrderSeq()).toBe(3);
  });

  it('rolls back a whole batch commit when any part fails', async () => {
    const store = await openStore(tempDir());
    await store.saveSeriesState(series('s1', 1));
    const poisoned = { ...contract('c-bad'), fundingSatoshis: 1n } as unknown as MatchedContract;
    await expect(
      store.commitBatch({
        batch: batch(1),
        orders: [order('r1')],
        contracts: [contract('c-ok'), poisoned],
        seriesState: series('s1', 2),
      }),
    ).rejects.toThrow();
    // Neither memory nor the database saw any part of it.
    expect(store.getBatches()).toHaveLength(0);
    expect(store.getOrder('r1')).toBeUndefined();
    expect(store.getContract('c-ok')).toBeUndefined();
    expect(store.getSeriesState('s1')?.openOracleSequence).toBe(1);
    const db = new DatabaseSync(store.databasePath!);
    const counts = db
      .prepare(
        'SELECT (SELECT count(*) FROM batches) b, (SELECT count(*) FROM orders) o, (SELECT count(*) FROM contracts) c',
      )
      .get();
    db.close();
    expect(counts).toEqual({ b: 0, o: 0, c: 0 });
  });

  it('updates a contract in place instead of duplicating it', async () => {
    const dir = tempDir();
    const a = await openStore(dir);
    await a.saveContract(contract('c1', 'awaiting_funding'));
    await a.saveContract(contract('c1', 'funded'));
    a.close();
    const b = await openStore(dir);
    expect(b.getContracts()).toHaveLength(1);
    expect(b.getContract('c1')?.status).toBe('funded');
  });

  it('imports the old JSON file once and renames it', async () => {
    const dir = tempDir();
    const legacy = {
      offers: [offer('o1')],
      contracts: [contract('c1', 'settled')],
      orders: [order('r1')],
      batches: [batch(1), batch(2)],
      seriesStates: [series('s1', 5)],
      nextOrderSeq: 42,
      reputations: [{ publicKey: '02cc', fundingsCompleted: 3, fundingDefaults: 0 }],
    };
    fs.writeFileSync(path.join(dir, LEGACY_JSON_FILE_NAME), JSON.stringify(legacy));

    const a = await openStore(dir);
    expect(a.getContract('c1')?.status).toBe('settled');
    expect(a.getBatches()).toHaveLength(2);
    expect(a.getReputation('02cc').fundingsCompleted).toBe(3);
    expect(a.takeOrderSeq()).toBe(42);
    expect(fs.existsSync(path.join(dir, LEGACY_JSON_FILE_NAME))).toBe(false);
    expect(fs.existsSync(path.join(dir, `${LEGACY_JSON_FILE_NAME}.imported`))).toBe(true);
    a.close();

    // A stale JSON file that reappears is ignored: no double import.
    fs.writeFileSync(path.join(dir, LEGACY_JSON_FILE_NAME), JSON.stringify(legacy));
    const b = await openStore(dir);
    expect(b.getBatches()).toHaveLength(2);
    expect(b.takeOrderSeq()).toBe(43);
  });

  it('refuses a database written by a newer schema', async () => {
    const dir = tempDir();
    const db = new DatabaseSync(path.join(dir, DATABASE_FILE_NAME));
    db.exec('PRAGMA user_version = 99;');
    db.close();
    await expect(new StateStore(dir).init()).rejects.toThrow(/newer than this server/);
  });

  it('keeps exactly MAX_STORED_BATCHES in memory and all of them on disk', async () => {
    const store = await openStore(':memory:');
    const seriesState = series('s1', 1);
    for (let i = 1; i <= MAX_STORED_BATCHES; i += 1) {
      await store.commitBatch({ batch: batch(i), orders: [], contracts: [], seriesState });
    }
    expect(store.getBatches()).toHaveLength(MAX_STORED_BATCHES);
    expect(store.getBatches()[0]).toEqual(batch(1));
    await store.commitBatch({
      batch: batch(MAX_STORED_BATCHES + 1),
      orders: [],
      contracts: [],
      seriesState,
    });
    expect(store.getBatches()).toHaveLength(MAX_STORED_BATCHES);
    expect(store.getBatches()[0]).toEqual(batch(2));
  });

  it('reloads only the newest MAX_STORED_BATCHES after a restart', async () => {
    const dir = tempDir();
    const a = await openStore(dir);
    a.close();
    const db = new DatabaseSync(path.join(dir, DATABASE_FILE_NAME));
    const insert = db.prepare('INSERT INTO batches (body) VALUES (?)');
    db.exec('BEGIN');
    for (let i = 1; i <= MAX_STORED_BATCHES + 1; i += 1) insert.run(JSON.stringify(batch(i)));
    db.exec('COMMIT');
    db.close();
    const b = await openStore(dir);
    const batches = b.getBatches();
    expect(batches).toHaveLength(MAX_STORED_BATCHES);
    expect(batches[0]).toEqual(batch(2));
    expect(batches[batches.length - 1]).toEqual(batch(MAX_STORED_BATCHES + 1));
  });
});

describe('database backups', () => {
  it('names backups so they sort by time', () => {
    expect(backupFileName(Date.UTC(2026, 11, 12, 8, 15, 0, 123))).toBe(
      'optn-hedge-20261212T081500Z.db',
    );
  });

  it('keeps exactly `keep` files and ignores unrelated files', () => {
    const dir = tempDir();
    for (const n of [1, 2, 3, 4]) {
      fs.writeFileSync(path.join(dir, backupFileName(Date.UTC(2026, 0, n))), '');
    }
    fs.writeFileSync(path.join(dir, 'notes.txt'), '');
    fs.writeFileSync(path.join(dir, 'optn-hedge-x.db.partial'), '');
    expect(pruneBackups(dir, 4)).toEqual([]);
    expect(pruneBackups(dir, 3)).toEqual([backupFileName(Date.UTC(2026, 0, 1))]);
    expect(fs.readdirSync(dir).sort()).toEqual(
      [
        backupFileName(Date.UTC(2026, 0, 2)),
        backupFileName(Date.UTC(2026, 0, 3)),
        backupFileName(Date.UTC(2026, 0, 4)),
        'notes.txt',
        'optn-hedge-x.db.partial',
      ].sort(),
    );
  });

  it('writes a backup that opens as a full copy of the live database', async () => {
    const dataDir = tempDir();
    const backupDir = path.join(dataDir, 'backups');
    const store = await openStore(dataDir);
    await store.saveContract(contract('c1', 'funded'));
    let now = Date.UTC(2026, 11, 12);
    const scheduler = new BackupScheduler(store, backupDir, 60_000, 2, () => now);
    const first = await scheduler.runOnce();
    now += 1000;
    await scheduler.runOnce();
    now += 1000;
    await scheduler.runOnce();
    expect(fs.readdirSync(backupDir)).toHaveLength(2);
    expect(fs.existsSync(first)).toBe(false);

    const copy = await openStore(path.join(tempDir(), 'restore'));
    copy.close();
    const restoredPath = path.join(path.dirname(copy.databasePath!), DATABASE_FILE_NAME);
    fs.copyFileSync(path.join(backupDir, backupFileName(now)), restoredPath);
    const restored = await openStore(path.dirname(restoredPath));
    expect(restored.getContract('c1')?.status).toBe('funded');
  });

  it('resolves the backup directory from BACKUP_DIR', () => {
    expect(resolveBackupDir(undefined, '/srv/data')).toBe('/srv/data/backups');
    expect(resolveBackupDir('', '/srv/data')).toBe('/srv/data/backups');
    expect(resolveBackupDir('off', '/srv/data')).toBeNull();
    expect(resolveBackupDir('OFF', '/srv/data')).toBeNull();
    expect(resolveBackupDir('/mnt/backup', '/srv/data')).toBe('/mnt/backup');
    expect(resolveBackupDir(undefined, ':memory:')).toBeNull();
  });
});
